# Private Notes

Your own notes beside the project, encrypted on this computer. An agent may suggest a note, and only you save it; a note gets to a chat only when you put it there.

- **The window** — the lock at the bottom of the launchpad, or *Open the Private Notes* in the palette. ⌘N — a new note, ⌘F — the search through titles and texts, ⌘L — lock. A note saves itself while you write.
- **A suggestion from an agent** — a card in the chat: Save, Edit, Skip. The question can't be turned off, in any permission mode. To ask for one, choose *Suggest a Note for the Private Notes* in a session's menu in the Agents console: the request lands in the chat's field, and you send it.
- **To a Chat…** — puts the open note into the field of the chat you choose. Nothing is sent until you send it.

## What is protected, and what isn't

Agents have one tool, `suggest_note`; there is none that reads or lists the notes, and the answer tells an agent only whether the note was saved.

- **A key on this computer.** The notes open together with Flux. The key lies on this computer too, so an agent you let run commands could, in theory, find it and decrypt the notes.
- **A key and a password.** Without the password the key opens nothing. While the notes are locked, their texts aren't in the plugin's memory either. While they are open, they are on the screen and in the memory as any open document is.

A note you put into a chat and send is no longer private: the agent gets it, and it stays in the chat's history.

## The files

In the plugin's data folder (`plugin-data/flux.notes` in Flux's folder):

- `vault/keys.json` — the main key, wrapped: by the device's key (kept in Flux's secrets), or by it and the password (Argon2id, 32 MiB, 24 passes); and by the recovery code.
- `vault/notes/<number>.note` — a file for each note: ChaCha20-Poly1305 with a nonce of its own for every writing; the note's number and the format's version are authenticated. The number and the size of the notes and the time of their files can be seen; titles, texts and dates can't.
- `vault-old-<date>/` — the notes set aside by *Start Over*.

Two Flux windows may have the same note open: neither overwrites the other's text — the second one is saved beside as "… (another version)".

### Recovery

The recovery code opens the notes when the key is gone (the folder was moved to another computer) or the password is forgotten. Uninstalling the plugin keeps the notes and the key: install it again, and they open as before. A new one can be made under *Protection* while the notes are open; the old one stops working then.

To get back the notes set aside by *Start Over*: close Flux, rename `vault` to something else and `vault-old-<date>` to `vault`, open the notes and enter their recovery code.

Without the code, the password and the key nobody can open the notes, Flux included.

## Building

```sh
cargo test                                       # the storage and the cipher, without Flux
cargo build --release --target wasm32-wasip2
```
