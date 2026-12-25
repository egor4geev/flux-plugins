//! The life of a vault on a real disk.

use std::fs;
use std::path::PathBuf;

use super::*;
use crate::model::crypto::{Kdf, SecretKey};

/// A folder of a test, gone with it.
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let place = std::env::temp_dir().join(format!("flux-notes-{}-{name}", std::process::id()));
        fs::remove_dir_all(&place).ok();
        fs::create_dir_all(&place).unwrap();
        Self(place)
    }

    fn vault(&self) -> Vault {
        Vault::new(&self.0)
    }

    fn file(&self, id: NoteId) -> PathBuf {
        self.0
            .join("vault/notes")
            .join(format!("{}.note", id.text()))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// Cheap: the tests are about the files.
fn quick() -> Kdf {
    serde_json::from_str(r#"{"memory":64,"passes":1}"#).unwrap()
}

fn note(title: &str, text: &str) -> Note {
    let mut note = Note::default();
    (note.title, note.text) = (title.into(), text.into());
    note
}

fn keys(vault: &Vault) -> KeyFile {
    match vault.state().unwrap() {
        VaultState::Ready(keys) => keys,
        other => panic!("{other:?}"),
    }
}

/// A vault without a password, on the disk.
fn made(place: &Place) -> (NewVault, OpenVault) {
    let new = NewVault::new(None, quick()).unwrap();
    let open = place.vault().create(&new).unwrap();
    (new, open)
}

fn other(title: &str) -> String {
    format!("{title} (another version)")
}

#[test]
fn writes_and_reads_notes() {
    let place = Place::new("writes");
    assert!(matches!(
        place.vault().state().unwrap(),
        VaultState::Missing
    ));
    let (new, open) = made(&place);
    let large = "Строка с ёлкой 🎄 и \"кавычками\"\n".repeat(20_000);
    assert!(large.len() > 1 << 20);
    let texts = [
        note("", ""),
        note("🎄 Ёлка", "Привет\r\n\tмир\0"),
        note("Большая", &large),
    ];
    let ids: Vec<NoteId> = texts
        .iter()
        .map(|note| open.add(note).unwrap().id)
        .collect();
    // The next start: the key comes from the secrets.
    let device = SecretKey::from_hex(&new.device().to_hex()).unwrap();
    let keys = keys(&place.vault());
    let again = place
        .vault()
        .opened(&keys, keys.unlock(&device, None).unwrap());
    let list = again.list().unwrap();
    assert_eq!(list.len(), 3);
    for (id, note) in ids.iter().zip(&texts) {
        let entry = list.iter().find(|entry| entry.id == *id).unwrap();
        assert!(entry.note() == Some(note));
    }
}

#[test]
fn nothing_readable_is_on_the_disk() {
    let place = Place::new("sealed");
    let new = NewVault::new(Some("пароль-1234"), quick()).unwrap();
    let open = place.vault().create(&new).unwrap();
    let entry = open.add(&note("Secret title", "Secret text")).unwrap();
    let mut all = fs::read(place.file(entry.id)).unwrap();
    all.extend(fs::read(place.0.join("vault/keys.json")).unwrap());
    let holds = |word: &str| all.windows(word.len()).any(|part| part == word.as_bytes());
    for word in [
        "Secret",
        "title",
        "source",
        "пароль",
        new.code(),
        &new.device().to_hex(),
    ] {
        assert!(!holds(word), "{word}");
    }
    assert!(holds("FXNOTE") && holds("\"password\""));
}

#[test]
fn a_password_needs_the_password_and_the_device() {
    let place = Place::new("password");
    let new = NewVault::new(Some("prism"), quick()).unwrap();
    place.vault().create(&new).unwrap();
    let keys = keys(&place.vault());
    assert!(keys.has_password());
    assert!(keys.unlock(new.device(), Some("prism")).is_ok());
    let wrong = Some(VaultError::WrongSecret);
    assert_eq!(keys.unlock(new.device(), Some("Prism")).err(), wrong);
    assert_eq!(keys.unlock(new.device(), None).err(), wrong);
    let stranger = SecretKey::random().unwrap();
    assert_eq!(keys.unlock(&stranger, Some("prism")).err(), wrong);
}

#[test]
fn the_recovery_code_opens_without_the_device() {
    let place = Place::new("recovery");
    let (new, open) = made(&place);
    open.add(&note("Kept", "")).unwrap();
    let mut keys = keys(&place.vault());
    let stranger = SecretKey::random().unwrap();
    assert_eq!(
        keys.unlock(&stranger, None).err(),
        Some(VaultError::WrongKey)
    );
    assert_eq!(
        keys.recover("FLUX-2222-2222-2222-2222").err(),
        Some(VaultError::WrongSecret)
    );
    assert_eq!(keys.recover("no").err(), Some(VaultError::WrongSecret));
    let main = keys.recover(&new.code().to_lowercase()).unwrap();
    // A new device key takes the lost one's place.
    keys.protect(&main, &stranger, None, quick()).unwrap();
    place.vault().write_keys(&keys).unwrap();
    let keys = self::keys(&place.vault());
    let open = place
        .vault()
        .opened(&keys, keys.unlock(&stranger, None).unwrap());
    assert_eq!(open.list().unwrap()[0].note().unwrap().title, "Kept");
    assert!(keys.unlock(new.device(), None).is_err());
    assert!(keys.recover(new.code()).is_ok());
}

#[test]
fn a_new_code_replaces_the_old_one() {
    let place = Place::new("code");
    let (new, open) = made(&place);
    let mut keys = keys(&place.vault());
    let code = keys.renew_code(open.main(), quick()).unwrap();
    place.vault().write_keys(&keys).unwrap();
    let keys = self::keys(&place.vault());
    assert!(keys.recover(&code).is_ok());
    assert!(keys.recover(new.code()).is_err());
}

#[test]
fn a_password_is_set_changed_and_taken_away() {
    let place = Place::new("change");
    let (new, open) = made(&place);
    open.add(&note("Kept", "")).unwrap();
    let vault = place.vault();
    let steps = |password: Option<&str>, gone: Option<&str>| {
        let mut keys = keys(&vault);
        keys.protect(open.main(), new.device(), password, quick())
            .unwrap();
        vault.write_keys(&keys).unwrap();
        let keys = self::keys(&vault);
        assert_eq!(keys.has_password(), password.is_some());
        let main = keys.unlock(new.device(), password).unwrap();
        assert_eq!(vault.opened(&keys, main).list().unwrap().len(), 1);
        if password.is_some() {
            assert!(keys.unlock(new.device(), gone).is_err());
        }
        assert!(keys.recover(new.code()).is_ok());
    };
    steps(Some("first"), None);
    steps(Some("second"), Some("first"));
    steps(None, Some("second"));
}

#[test]
fn a_damaged_note_hides_no_other() {
    let place = Place::new("damaged");
    let (_, open) = made(&place);
    let whole = open.add(&note("Whole", "")).unwrap();
    let damaged = ["cut", "changed", "empty", "strange", "newer", "swapped"].map(|what| {
        let entry = open.add(&note(what, "text")).unwrap();
        let mut bytes = fs::read(place.file(entry.id)).unwrap();
        match what {
            "cut" => bytes.truncate(30),
            "changed" => *bytes.last_mut().unwrap() ^= 1,
            "empty" => bytes.clear(),
            "strange" => bytes = b"hello".to_vec(),
            "newer" => bytes[6] = 2,
            // Another note's file under this one's number.
            _ => bytes = fs::read(place.file(whole.id)).unwrap(),
        }
        fs::write(place.file(entry.id), &bytes).unwrap();
        (entry.id, bytes)
    });
    fs::write(place.0.join("vault/notes/readme.note"), "not ours").unwrap();
    let list = open.list().unwrap();
    assert_eq!(list.len(), 7);
    assert_eq!(
        list.iter().filter(|entry| entry.note().is_some()).count(),
        1
    );
    for (id, bytes) in &damaged {
        let entry = list.iter().find(|entry| entry.id == *id).unwrap();
        let newer = bytes.get(6) == Some(&2);
        assert_eq!(entry.content == Content::Newer, newer);
        assert_eq!(&fs::read(place.file(*id)).unwrap(), bytes);
    }
}

#[test]
fn a_writing_cut_off_leaves_the_old_note() {
    let place = Place::new("cut");
    let (_, open) = made(&place);
    let entry = open.add(&note("Old", "text")).unwrap();
    // What a writing stopped in the middle leaves.
    let aside = place.file(entry.id).with_extension("0011.tmp");
    fs::write(&aside, b"FXNOTE\x01half").unwrap();
    let list = open.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].note().unwrap().title, "Old");
    assert!(
        aside.exists(),
        "it may be another window's, being written now"
    );
}

#[cfg(unix)]
#[test]
fn a_writing_that_failed_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new("failed");
    let (_, open) = made(&place);
    let entry = open.add(&note("Old", "text")).unwrap();
    let folder = place.0.join("vault/notes");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let saved = open.save(entry.id, entry.revision, &note("New", ""), other);
    let added = open.add(&note("One more", ""));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(saved, Err(VaultError::Disk(_))), "{saved:?}");
    assert!(added.is_err());
    let list = open.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].note().unwrap().title, "Old");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn two_windows_lose_nothing() {
    let place = Place::new("windows");
    let (new, one) = made(&place);
    let keys = keys(&place.vault());
    let two = place
        .vault()
        .opened(&keys, keys.unlock(new.device(), None).unwrap());
    let entry = one.add(&note("Plan", "start")).unwrap();
    let seen = two.read(entry.id).unwrap();
    let saved = one
        .save(entry.id, entry.revision, &note("Plan", "one"), other)
        .unwrap();
    assert!(matches!(saved, Saved::Written(_)));
    // The second window still has the first writing in hand.
    let Saved::Beside(beside) = two
        .save(entry.id, seen.revision, &note("Plan", "two"), other)
        .unwrap()
    else {
        panic!("written over");
    };
    let mut found: Vec<_> = one
        .list()
        .unwrap()
        .iter()
        .map(|entry| entry.note().unwrap())
        .map(|note| (note.title.clone(), note.text.clone()))
        .collect();
    found.sort();
    let pair = |title: &str, text: &str| (title.to_string(), text.to_string());
    assert_eq!(
        found,
        [pair("Plan", "one"), pair("Plan (another version)", "two")]
    );
    // From now on it writes its own.
    let saved = two
        .save(beside.id, beside.revision, &note("Mine", "two"), other)
        .unwrap();
    assert!(matches!(saved, Saved::Written(_)));
    assert_eq!(
        two.remove(entry.id, seen.revision),
        Err(VaultError::Changed)
    );
    assert_eq!(two.list().unwrap().len(), 2);
}

#[test]
fn a_note_removed_meanwhile_comes_back_with_the_text() {
    let place = Place::new("removed");
    let (_, open) = made(&place);
    let entry = open.add(&note("Draft", "a")).unwrap();
    open.remove(entry.id, entry.revision).unwrap();
    assert!(open.list().unwrap().is_empty());
    open.remove(entry.id, entry.revision).unwrap();
    let saved = open
        .save(entry.id, entry.revision, &note("Draft", "ab"), other)
        .unwrap();
    assert!(matches!(saved, Saved::Written(_)));
    assert_eq!(open.list().unwrap()[0].note().unwrap().text, "ab");
}

#[test]
fn setting_up_never_takes_the_place_of_a_vault() {
    let place = Place::new("exists");
    let (_, open) = made(&place);
    open.add(&note("Kept", "")).unwrap();
    let another = NewVault::new(None, quick()).unwrap();
    assert_eq!(
        place.vault().create(&another).err(),
        Some(VaultError::Exists)
    );
    assert_eq!(open.list().unwrap().len(), 1);
    // A folder without a key file is a vault too: a damaged one.
    fs::remove_file(place.0.join("vault/keys.json")).unwrap();
    assert!(matches!(
        place.vault().state().unwrap(),
        VaultState::Damaged
    ));
    assert_eq!(
        place.vault().create(&another).err(),
        Some(VaultError::Exists)
    );
    assert_eq!(fs::read_dir(&place.0).unwrap().count(), 1);
}

#[test]
fn beginning_anew_keeps_the_old_vault() {
    let place = Place::new("anew");
    let vault = place.vault();
    let (old, open) = made(&place);
    open.add(&note("Old", "")).unwrap();
    assert_eq!(
        vault.set_aside("2026-12-25").unwrap(),
        "vault-old-2026-12-25"
    );
    assert!(matches!(vault.state().unwrap(), VaultState::Missing));
    made(&place);
    // A window that still has the old key can't write into the new vault.
    assert_eq!(
        open.add(&note("Lost", "")).err(),
        Some(VaultError::Replaced)
    );
    assert_eq!(open.list().err(), Some(VaultError::Replaced));
    assert_eq!(
        vault.set_aside("2026-12-25").unwrap(),
        "vault-old-2026-12-25-2"
    );
    // Put back by hand, the old one opens with its code.
    fs::rename(place.0.join("vault-old-2026-12-25"), place.0.join("vault")).unwrap();
    let keys = keys(&vault);
    let open = vault.opened(&keys, keys.recover(old.code()).unwrap());
    assert_eq!(open.list().unwrap()[0].note().unwrap().title, "Old");
}

#[test]
fn a_key_file_of_another_format_is_left_alone() {
    let place = Place::new("format");
    let (_, _open) = made(&place);
    let path = place.0.join("vault/keys.json");
    let written = fs::read_to_string(&path).unwrap();
    let newer = written.replace("\"format\": 1", "\"format\": 2");
    assert_ne!(newer, written);
    fs::write(&path, &newer).unwrap();
    assert!(matches!(place.vault().state().unwrap(), VaultState::Newer));
    for damaged in [
        "",
        "{}",
        "[]",
        "{\"format\": 0}",
        &written[..written.len() / 2],
    ] {
        fs::write(&path, damaged).unwrap();
        assert!(
            matches!(place.vault().state().unwrap(), VaultState::Damaged),
            "{damaged}"
        );
    }
}

#[test]
fn a_key_file_that_asks_for_too_much_is_damaged() {
    let place = Place::new("greedy");
    let new = NewVault::new(Some("prism"), quick()).unwrap();
    place.vault().create(&new).unwrap();
    let path = place.0.join("vault/keys.json");
    let greedy = fs::read_to_string(&path)
        .unwrap()
        .replace("\"memory\": 64", "\"memory\": 4000000000");
    fs::write(&path, greedy).unwrap();
    let opened = keys(&place.vault()).unlock(new.device(), Some("prism"));
    assert_eq!(opened.err(), Some(VaultError::Damaged));
}

#[test]
fn what_is_printed_tells_nothing() {
    let new = NewVault::new(None, quick()).unwrap();
    let printed = format!("{:?} {:?}", note("Title", "words"), new.device());
    assert!(!printed.contains("Title") && !printed.contains("words"));
    assert!(!printed.contains(new.device().to_hex().as_str()));
}
