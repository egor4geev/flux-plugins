//! Pinned model artifacts, on-demand downloading, SHA-256 verification, and cleanup for
//! `fluxgram-asr`:
//! - ONNX Runtime v1.23.2 shared library (`libonnxruntime.dylib` on macOS, `onnxruntime.dll` on
//!   Windows)
//! - Sber GigaAM v3 E2E CTC INT8 ONNX (`v3_e2e_ctc.int8.onnx`, MIT) + vocab (`v3_e2e_ctc_vocab.txt`)
//! - Silero VAD 16 kHz ONNX (`silero_vad_16k_op15.onnx`, MIT)

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde::Serialize;
use sha2::{Digest, Sha256};

const MODEL_FILE: &str = "v3_e2e_ctc.int8.onnx";
const VOCAB_FILE: &str = "v3_e2e_ctc_vocab.txt";
const VAD_FILE: &str = "silero_vad_16k_op15.onnx";

const MODEL_URL: &str =
    "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc.int8.onnx";
const MODEL_SHA256: &str = "2e3fcb7a7b66030336fd10c2fcfb033bd1dc7e1bf238fe5cfd83b1d0cfc9d28e";
const MODEL_BYTES: u64 = 224_893_347;

const VOCAB_URL: &str =
    "https://huggingface.co/istupakov/gigaam-v3-onnx/resolve/main/v3_e2e_ctc_vocab.txt";
const VOCAB_SHA256: &str = "142de7570b3de5b3035ce111a89c228e80e6085273731d944093ddf24fa539cd";
const VOCAB_BYTES: u64 = 2_007;

const VAD_URL: &str = "https://raw.githubusercontent.com/snakers4/silero-vad/446da2ad95fc90d67a3b12e12ea3f5410b9b3ec4/src/silero_vad/data/silero_vad_16k_op15.onnx";
const VAD_SHA256: &str = "59892301a48e373121ff29ef512598b4e5ff7ebba1a461e05d490fb3c21b354b";
const VAD_BYTES: u64 = 1_250_000;

struct OrtArtifact {
    url: &'static str,
    sha256: &'static str,
    archive_bytes: u64,
    lib_filename: &'static str,
    is_zip: bool,
}

fn ort_artifact() -> Result<OrtArtifact, String> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        Ok(OrtArtifact {
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-osx-arm64-1.23.2.tgz",
            sha256: "b4d513ab2b26f088c66891dbbc1408166708773d7cc4163de7bdca0e9bbb7856",
            archive_bytes: 9_999_931,
            lib_filename: "libonnxruntime.1.23.2.dylib",
            is_zip: false,
        })
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        Ok(OrtArtifact {
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-osx-x86_64-1.23.2.tgz",
            sha256: "d10359e16347b57d9959f7e80a225a5b4a66ed7d7e007274a15cae86836485a6",
            archive_bytes: 11_676_322,
            lib_filename: "libonnxruntime.1.23.2.dylib",
            is_zip: false,
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Ok(OrtArtifact {
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-win-x64-1.23.2.zip",
            sha256: "0b38df9af21834e41e73d602d90db5cb06dbd1ca618948b8f1d66d607ac9f3cd",
            archive_bytes: 78_127_794,
            lib_filename: "onnxruntime.dll",
            is_zip: true,
        })
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Ok(OrtArtifact {
            url: "https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-win-arm64-1.23.2.zip",
            sha256: "1cfe88b6435df3b5fb0e9f6bd7d6f5df1e887b6174de7f6e2a47bab956f3f168",
            archive_bytes: 78_932_411,
            lib_filename: "onnxruntime.dll",
            is_zip: true,
        })
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        Err("ONNX Runtime binaries are not configured for this OS/architecture".into())
    }
}

/// Resolved file paths inside the model directory.
#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub ort_lib: PathBuf,
    pub model: PathBuf,
    pub vocab: PathBuf,
    pub vad: PathBuf,
}

impl ModelPaths {
    pub fn in_dir(dir: &Path) -> Result<Self, String> {
        let ort = ort_artifact()?;
        Ok(Self {
            ort_lib: dir.join(ort.lib_filename),
            model: dir.join(MODEL_FILE),
            vocab: dir.join(VOCAB_FILE),
            vad: dir.join(VAD_FILE),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelStatus {
    pub ready: bool,
    pub total_bytes: u64,
    pub installed_bytes: u64,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub overall_downloaded: u64,
    pub overall_total: u64,
}

fn marker_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".verified");
    PathBuf::from(name)
}

fn is_verified(file: &Path, expected_tag: &str) -> bool {
    let Ok(meta) = fs::metadata(file) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let expected = format!("{expected_tag}:{}", meta.len());
    fs::read_to_string(marker_path(file))
        .map(|s| s.trim() == expected)
        .unwrap_or(false)
}

fn write_marker(file: &Path, expected_tag: &str) -> Result<(), String> {
    let len = fs::metadata(file)
        .map_err(|e| format!("stat {}: {e}", file.display()))?
        .len();
    fs::write(marker_path(file), format!("{expected_tag}:{len}"))
        .map_err(|e| format!("write marker {}: {e}", file.display()))
}

pub fn status(dir: &Path) -> Result<ModelStatus, String> {
    let ort = ort_artifact()?;
    let paths = ModelPaths::in_dir(dir)?;
    let total_bytes = ort.archive_bytes + VAD_BYTES + VOCAB_BYTES + MODEL_BYTES;

    let mut missing = Vec::new();
    let mut installed_bytes = 0u64;

    let checks = [
        ("ort", &paths.ort_lib, ort.sha256),
        ("vad", &paths.vad, VAD_SHA256),
        ("vocab", &paths.vocab, VOCAB_SHA256),
        ("model", &paths.model, MODEL_SHA256),
    ];
    for (stage, path, tag) in checks {
        if is_verified(path, tag) {
            if let Ok(meta) = fs::metadata(path) {
                installed_bytes += meta.len();
            }
        } else {
            missing.push(stage.to_string());
        }
    }

    Ok(ModelStatus {
        ready: missing.is_empty(),
        total_bytes,
        installed_bytes,
        missing,
    })
}

pub fn delete_all(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let ort = ort_artifact()?;
    let paths = ModelPaths::in_dir(dir)?;
    for path in [&paths.ort_lib, &paths.model, &paths.vocab, &paths.vad] {
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(marker_path(path));
    }
    let _ = fs::remove_file(dir.join(format!("{}.part", ort.lib_filename)));
    let _ = fs::remove_file(dir.join(format!("{MODEL_FILE}.part")));
    let _ = fs::remove_file(dir.join(format!("{VOCAB_FILE}.part")));
    let _ = fs::remove_file(dir.join(format!("{VAD_FILE}.part")));
    let _ = fs::remove_file(dir.join("ort-archive.part"));
    // Remove directory if empty.
    let _ = fs::remove_dir(dir);
    Ok(())
}

/// Downloads and verifies any missing model/runtime artifacts into `dir`, reporting progress.
pub fn download_all(
    dir: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<u64, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    let ort = ort_artifact()?;
    let paths = ModelPaths::in_dir(dir)?;
    let overall_total = ort.archive_bytes + VAD_BYTES + VOCAB_BYTES + MODEL_BYTES;
    let mut overall_done = 0u64;

    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .build()
        .new_agent();

    // 1. ONNX Runtime shared library
    if !is_verified(&paths.ort_lib, ort.sha256) {
        let archive_path = dir.join("ort-archive.part");
        download_verified_file(
            &agent,
            ort.url,
            &archive_path,
            ort.sha256,
            ort.archive_bytes,
            "ort",
            overall_done,
            overall_total,
            &mut on_progress,
        )?;
        extract_ort_library(&archive_path, &paths.ort_lib, ort.lib_filename, ort.is_zip)?;
        let _ = fs::remove_file(&archive_path);
        write_marker(&paths.ort_lib, ort.sha256)?;
    }
    overall_done += ort.archive_bytes;

    // 2. Silero VAD 16 kHz
    if !is_verified(&paths.vad, VAD_SHA256) {
        download_verified_file(
            &agent,
            VAD_URL,
            &paths.vad,
            VAD_SHA256,
            VAD_BYTES,
            "vad",
            overall_done,
            overall_total,
            &mut on_progress,
        )?;
        write_marker(&paths.vad, VAD_SHA256)?;
    }
    overall_done += VAD_BYTES;

    // 3. GigaAM v3 E2E CTC vocabulary
    if !is_verified(&paths.vocab, VOCAB_SHA256) {
        download_verified_file(
            &agent,
            VOCAB_URL,
            &paths.vocab,
            VOCAB_SHA256,
            VOCAB_BYTES,
            "vocab",
            overall_done,
            overall_total,
            &mut on_progress,
        )?;
        write_marker(&paths.vocab, VOCAB_SHA256)?;
    }
    overall_done += VOCAB_BYTES;

    // 4. GigaAM v3 E2E CTC INT8 ONNX (~219 MB)
    if !is_verified(&paths.model, MODEL_SHA256) {
        download_verified_file(
            &agent,
            MODEL_URL,
            &paths.model,
            MODEL_SHA256,
            MODEL_BYTES,
            "model",
            overall_done,
            overall_total,
            &mut on_progress,
        )?;
        write_marker(&paths.model, MODEL_SHA256)?;
    }
    overall_done += MODEL_BYTES;

    on_progress(DownloadProgress {
        stage: "done".into(),
        downloaded: overall_total,
        total: overall_total,
        overall_downloaded: overall_done.min(overall_total),
        overall_total,
    });

    Ok(status(dir)?.installed_bytes)
}

#[allow(clippy::too_many_arguments)]
fn download_verified_file(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    expected_size: u64,
    stage: &str,
    overall_base: u64,
    overall_total: u64,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), String> {
    let part = dest.with_extension("part");
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("download {stage} ({url}): {e}"))?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(expected_size);

    let mut reader = response.into_body().into_reader();
    let mut out = File::create(&part).map_err(|e| format!("create {}: {e}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now() - Duration::from_secs(1);

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("read {stage}: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("write {}: {e}", part.display()))?;
        hasher.update(&buf[..n]);
        downloaded += n as u64;

        if last_report.elapsed() >= Duration::from_millis(250) {
            on_progress(DownloadProgress {
                stage: stage.to_string(),
                downloaded,
                total,
                overall_downloaded: (overall_base + downloaded).min(overall_total),
                overall_total,
            });
            last_report = Instant::now();
        }
    }
    out.flush()
        .map_err(|e| format!("flush {}: {e}", part.display()))?;
    drop(out);

    let actual = hex_lower(&hasher.finalize());
    if actual != expected_sha256 {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "checksum mismatch for {stage}: got {actual}, expected {expected_sha256}"
        ));
    }

    fs::rename(&part, dest).map_err(|e| {
        let _ = fs::remove_file(&part);
        format!("move {} -> {}: {e}", part.display(), dest.display())
    })?;

    on_progress(DownloadProgress {
        stage: stage.to_string(),
        downloaded: total,
        total,
        overall_downloaded: (overall_base + total).min(overall_total),
        overall_total,
    });
    Ok(())
}

fn extract_ort_library(
    archive: &Path,
    dest: &Path,
    lib_filename: &str,
    is_zip: bool,
) -> Result<(), String> {
    let tmp = dest.with_extension("extract");
    let res = if is_zip {
        extract_from_zip(archive, &tmp, lib_filename)
    } else {
        extract_from_tgz(archive, &tmp, lib_filename)
    };
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename {}: {e}", dest.display())
    })
}

fn extract_from_tgz(archive: &Path, dest: &Path, lib_filename: &str) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("open archive: {e}"))?;
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    for entry in tar.entries().map_err(|e| format!("read tgz: {e}"))? {
        let mut entry = entry.map_err(|e| format!("tgz entry: {e}"))?;
        let path = entry.path().map_err(|e| format!("tgz path: {e}"))?;
        let matches = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == lib_filename);
        if matches && entry.header().entry_type().is_file() {
            let mut out = File::create(dest).map_err(|e| format!("create lib: {e}"))?;
            io::copy(&mut entry, &mut out).map_err(|e| format!("extract lib: {e}"))?;
            out.flush().map_err(|e| format!("flush lib: {e}"))?;
            return Ok(());
        }
    }
    Err(format!(
        "{lib_filename} not found inside ONNX Runtime archive"
    ))
}

fn extract_from_zip(archive: &Path, dest: &Path, lib_filename: &str) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("open zip: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("read zip: {e}"))?;
    for idx in 0..zip.len() {
        let mut entry = zip.by_index(idx).map_err(|e| format!("zip entry: {e}"))?;
        if entry.is_file() {
            let name = entry.name();
            if name
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|base| base.eq_ignore_ascii_case(lib_filename))
            {
                let mut out = File::create(dest).map_err(|e| format!("create dll: {e}"))?;
                io::copy(&mut entry, &mut out).map_err(|e| format!("extract dll: {e}"))?;
                out.flush().map_err(|e| format!("flush dll: {e}"))?;
                return Ok(());
            }
        }
    }
    Err(format!("{lib_filename} not found inside ONNX Runtime zip"))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
