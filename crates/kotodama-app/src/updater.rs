use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

const REPO: &str = "FirstUnknown/Kotodama";
const RELEASE_API: &str = "https://api.github.com/repos/FirstUnknown/Kotodama/releases/latest";
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/FirstUnknown/Kotodama/releases/download/";
const ASSET_NAME: &str = "Kotodama.exe";
const MANIFEST_NAME: &str = "Kotodama_release_manifest.json";
const MANIFEST_SIG_NAME: &str = "Kotodama_release_manifest.sig";
const RELEASE_PUBLIC_KEY_HEX: &str = include_str!("../release_public_key.txt");
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

fn version_key(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

fn is_newer(candidate: &str, current: &str) -> bool {
    let a = version_key(candidate);
    let b = version_key(current);
    if a.is_empty() || b.is_empty() || a[0] == 0 {
        return false;
    }
    for i in 0..a.len().max(b.len()) {
        match a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

fn api_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("Kotodama-Updater/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .context("Не удалось подготовить сетевой клиент")
}

async fn fetch_latest_release(client: &reqwest::Client) -> Result<Value> {
    let response = client
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Не удалось связаться с GitHub. Проверьте подключение к интернету.")?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let brief: String = body.chars().take(240).collect();
        bail!("GitHub вернул HTTP {status}: {brief}");
    }
    response.json().await.context("Некорректный ответ GitHub Releases")
}

fn find_asset<'a>(release: &'a Value) -> Option<&'a Value> {
    find_asset_named(release, ASSET_NAME)
}

fn find_asset_named<'a>(release: &'a Value, name: &str) -> Option<&'a Value> {
    release
        .get("assets")?
        .as_array()?
        .iter()
        .find(|asset| {
            asset
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
}

fn sha256_from_release(asset: &Value) -> Option<String> {
    asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_string)
}

fn describe_release(release: &Value) -> Result<Value> {
    let tag = release
        .get("tag_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("В ответе GitHub нет номера релиза")?;
    let latest = tag.trim_start_matches(|c| c == 'v' || c == 'V').to_string();
    let has_update = is_newer(&latest, CURRENT_VERSION);
    let asset = find_asset(release);
    let manifest_asset = find_asset_named(release, MANIFEST_NAME);
    let signature_asset = find_asset_named(release, MANIFEST_SIG_NAME);
    let sha256 = asset.and_then(sha256_from_release);
    let download_url = asset
        .and_then(|a| a.get("browser_download_url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let safe_url = download_url.starts_with(RELEASE_DOWNLOAD_PREFIX);
    let manifest_url = manifest_asset
        .and_then(|asset| asset.get("browser_download_url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let signature_url = signature_asset
        .and_then(|asset| asset.get("browser_download_url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let manifest_available = manifest_url.starts_with(RELEASE_DOWNLOAD_PREFIX)
        && signature_url.starts_with(RELEASE_DOWNLOAD_PREFIX);
    let install_available =
        has_update && asset.is_some() && sha256.is_some() && safe_url && manifest_available;
    let notes: String = release
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(8000)
        .collect();
    Ok(json!({
        "ok": true,
        "current_version": CURRENT_VERSION,
        "latest_version": latest,
        "tag": tag,
        "has_update": has_update,
        "install_available": install_available,
        "title": release.get("name").and_then(Value::as_str).unwrap_or(""),
        "notes": notes,
        "published_at": release.get("published_at").and_then(Value::as_str).unwrap_or(""),
        "release_url": release.get("html_url").and_then(Value::as_str).unwrap_or(""),
        "asset_name": asset.and_then(|a| a.get("name")).and_then(Value::as_str).unwrap_or(ASSET_NAME),
        "asset_size": asset.and_then(|a| a.get("size")).and_then(Value::as_u64),
        "asset_sha256": sha256,
        "download_url": download_url,
        "manifest_available": manifest_available,
        "manifest_url": manifest_url,
        "manifest_signature_url": signature_url,
    }))
}

pub async fn check_update() -> Value {
    let result = async {
        let client = api_client()?;
        let release = fetch_latest_release(&client).await?;
        describe_release(&release)
    }
    .await;
    match result {
        Ok(value) => value,
        Err(err) => json!({ "ok": false, "error": format!("{err:#}") }),
    }
}

#[cfg(target_os = "windows")]
fn quote_powershell(value: &str) -> String {
    value.replace('\'', "''")
}

fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn hex_to_bytes<const N: usize>(value: &str) -> Result<[u8; N]> {
    let value = value.trim();
    if value.len() != N * 2 {
        bail!("Ожидалось {} hex-байт, получено {}", N, value.len() / 2);
    }
    let mut out = [0u8; N];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .context("Некорректный hex в подписи релиза")?;
    }
    Ok(out)
}

fn verify_manifest_signature(
    manifest: &[u8],
    signature_hex: &str,
    public_key_hex: &str,
) -> Result<()> {
    let key: [u8; 32] = hex_to_bytes(public_key_hex)?;
    let verifier = VerifyingKey::from_bytes(&key).context("Некорректный публичный ключ релиза")?;
    let signature_bytes: [u8; 64] = hex_to_bytes(signature_hex)?;
    let signature = Signature::from_bytes(&signature_bytes);
    verifier
        .verify(manifest, &signature)
        .context("Подпись релизного манифеста недействительна")?;
    Ok(())
}

fn validate_signed_manifest(manifest: &Value, expected_tag: &str) -> Result<()> {
    if manifest.get("schema").and_then(Value::as_u64) != Some(1) {
        bail!("Неподдерживаемая схема релизного манифеста");
    }
    if manifest.get("tag").and_then(Value::as_str) != Some(expected_tag) {
        bail!("Тег релизного манифеста не совпадает с тегом GitHub Release");
    }
    if !manifest
        .get("exe_sha256")
        .and_then(Value::as_str)
        .is_some_and(valid_sha256_hex)
    {
        bail!("В релизном манифесте нет корректного SHA-256 EXE");
    }
    if manifest
        .get("exe_size")
        .and_then(Value::as_u64)
        .is_none()
    {
        bail!("В релизном манифесте нет размера EXE");
    }
    if !manifest
        .get("resources")
        .and_then(Value::as_array)
        .is_some_and(|resources| {
            resources.iter().all(|entry| {
                entry.get("path").and_then(Value::as_str).is_some()
                    && entry
                        .get("sha256")
                        .and_then(Value::as_str)
                        .is_some_and(valid_sha256_hex)
                    && entry.get("size").and_then(Value::as_u64).is_some()
            })
        })
    {
        bail!("В релизном манифесте некорректный список ресурсов");
    }
    Ok(())
}

async fn fetch_signed_manifest(
    client: &reqwest::Client,
    manifest_url: &str,
    signature_url: &str,
    expected_tag: &str,
) -> Result<Value> {
    if !manifest_url.starts_with(RELEASE_DOWNLOAD_PREFIX)
        || !signature_url.starts_with(RELEASE_DOWNLOAD_PREFIX)
    {
        bail!("Ссылки на релизный манифест не принадлежат репозиторию {REPO}.");
    }
    let manifest = client
        .get(manifest_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Не удалось скачать релизный манифест")?
        .error_for_status()
        .context("GitHub не отдал релизный манифест")?
        .bytes()
        .await
        .context("Загрузка релизного манифеста прервалась")?;
    let signature_text = client
        .get(signature_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Не удалось скачать подпись релизного манифеста")?
        .error_for_status()
        .context("GitHub не отдал подпись релизного манифеста")?
        .text()
        .await
        .context("Загрузка подписи релизного манифеста прервалась")?;
    verify_manifest_signature(
        &manifest,
        &signature_text,
        RELEASE_PUBLIC_KEY_HEX.trim(),
    )?;
    let value: Value =
        serde_json::from_slice(&manifest).context("Некорректный JSON релизного манифеста")?;
    validate_signed_manifest(&value, expected_tag)?;
    Ok(value)
}

fn staging_file_path(exe: &Path, sha256: &str, nonce: u128) -> PathBuf {
    let filename = exe
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(ASSET_NAME);
    let short_hash = sha256.get(..16).unwrap_or(sha256);
    exe.with_file_name(format!(
        "{filename}.{short_hash}.{}.{nonce}.kotodama-update",
        std::process::id()
    ))
}

fn write_staged_update(exe: &Path, sha256: &str, bytes: &[u8]) -> Result<PathBuf> {
    if !valid_sha256_hex(sha256) {
        bail!("Некорректный SHA-256 обновления");
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for attempt in 0..16u128 {
        let staged = staging_file_path(exe, sha256, nonce.wrapping_add(attempt));
        match OpenOptions::new().write(true).create_new(true).open(&staged) {
            Ok(mut file) => {
                let written = (|| -> std::io::Result<()> {
                    file.write_all(bytes)?;
                    file.sync_all()
                })();
                if let Err(error) = written {
                    let _ = fs::remove_file(&staged);
                    return Err(error).context("Не удалось сохранить скачанное обновление");
                }
                return Ok(staged);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("Не удалось создать временный файл обновления"),
        }
    }
    bail!("Не удалось создать уникальный временный файл обновления")
}

#[cfg(target_os = "windows")]
fn sanitize_update_tag(tag: &str) -> String {
    tag.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
        .take(64)
        .collect()
}

#[cfg(target_os = "windows")]
fn build_restart_script(
    target: &Path,
    staged: &Path,
    backup: &Path,
    expected_sha: &str,
    tag: &str,
) -> String {
    let script = r#"$ErrorActionPreference = 'SilentlyContinue'
$oldPid = __PID__
for ($i = 0; $i -lt 80; $i++) {
  if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) { break }
  Start-Sleep -Milliseconds 500
}
$target = '__TARGET__'
$staged = '__STAGED__'
$backup = '__BACKUP__'
$expected = '__SHA__'
$actual = ''
try {
  $actual = (Get-FileHash -LiteralPath $staged -Algorithm SHA256 -ErrorAction Stop).Hash
} catch {
  Remove-Item -LiteralPath $staged -Force
  Remove-Item -LiteralPath $PSCommandPath -Force
  exit 2
}
if ($actual.ToLowerInvariant() -ne $expected) {
  Remove-Item -LiteralPath $staged -Force
  Remove-Item -LiteralPath $PSCommandPath -Force
  exit 2
}
try {
  if (Test-Path -LiteralPath $target -PathType Leaf) {
    Copy-Item -LiteralPath $target -Destination $backup -Force -ErrorAction Stop
  }
} catch {
  Remove-Item -LiteralPath $staged -Force
  Remove-Item -LiteralPath $PSCommandPath -Force
  exit 4
}
$moved = $false
for ($i = 0; $i -lt 120; $i++) {
  try {
    if (Test-Path -LiteralPath $staged -PathType Leaf) {
      $now = (Get-FileHash -LiteralPath $staged -Algorithm SHA256 -ErrorAction Stop).Hash
      if ($now.ToLowerInvariant() -ne $expected) { break }
      Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop
      $moved = $true
      break
    }
  } catch {}
  Start-Sleep -Milliseconds 500
}
if ($moved) {
  try {
    Start-Process -FilePath $target -WorkingDirectory (Split-Path -Parent $target) -ErrorAction Stop
    Remove-Item -LiteralPath $PSCommandPath -Force
    exit 0
  } catch {
    if (Test-Path -LiteralPath $backup -PathType Leaf) {
      Copy-Item -LiteralPath $backup -Destination $target -Force
      Start-Process -FilePath $target -WorkingDirectory (Split-Path -Parent $target)
    }
    Remove-Item -LiteralPath $PSCommandPath -Force
    exit 3
  }
}
Remove-Item -LiteralPath $staged -Force
Remove-Item -LiteralPath $PSCommandPath -Force
exit 1
"#;
    let marker = format!("# Kotodama update {}\r\n", sanitize_update_tag(tag));
    let script = script
        .replace("__PID__", &std::process::id().to_string())
        .replace("__TARGET__", &quote_powershell(&target.display().to_string()))
        .replace("__STAGED__", &quote_powershell(&staged.display().to_string()))
        .replace("__BACKUP__", &quote_powershell(&backup.display().to_string()))
        .replace("__SHA__", expected_sha);
    format!("{marker}{script}")
}

#[cfg(target_os = "windows")]
fn write_new_helper_script(body: &[u8]) -> Result<PathBuf> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    for attempt in 0..16u128 {
        let path = std::env::temp_dir().join(format!(
            "kotodama_update_{}_{}_{}.ps1",
            std::process::id(),
            nonce.wrapping_add(attempt),
            attempt
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let written = (|| -> std::io::Result<()> {
                    file.write_all(body)?;
                    file.sync_all()
                })();
                if let Err(error) = written {
                    let _ = fs::remove_file(&path);
                    return Err(error).context("Не удалось записать скрипт перезапуска обновления");
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("Не удалось создать скрипт перезапуска обновления"),
        }
    }
    bail!("Не удалось создать уникальный скрипт перезапуска обновления")
}

#[cfg(target_os = "windows")]
fn spawn_restart_helper(
    target: &Path,
    staged: &Path,
    backup: &Path,
    expected_sha: &str,
    tag: &str,
) -> Result<()> {
    use std::os::windows::process::CommandExt;

    if !valid_sha256_hex(expected_sha) {
        bail!("Некорректный SHA-256 обновления");
    }
    let script = build_restart_script(target, staged, backup, expected_sha, tag);
    let mut body = Vec::with_capacity(script.len() + 3);
    body.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    body.extend_from_slice(script.as_bytes());
    let script_path = write_new_helper_script(&body)?;

    let mut command = std::process::Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x08000000);
    match command.spawn() {
        Ok(_) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&script_path);
            Err(error).context("Не удалось запустить скрипт перезапуска обновления")
        }
    }
}

async fn install_update_inner(app: &AppHandle) -> Result<Value> {
    let client = api_client()?;
    let release = fetch_latest_release(&client).await?;
    let info = describe_release(&release)?;
    if !info["has_update"].as_bool().unwrap_or(false) {
        return Ok(json!({
            "ok": true,
            "up_to_date": true,
            "version": info["latest_version"],
            "message": "Установлена последняя версия Kotodama.",
        }));
    }
    if !info["install_available"].as_bool().unwrap_or(false) {
        bail!("В последнем релизе нет подходящего Kotodama.exe с SHA-256 и подписанным манифестом. Скачайте обновление вручную со страницы Releases.");
    }
    let manifest = fetch_signed_manifest(
        &client,
        info["manifest_url"].as_str().unwrap_or(""),
        info["manifest_signature_url"].as_str().unwrap_or(""),
        info["tag"].as_str().unwrap_or(""),
    )
    .await?;
    let signed_sha = manifest["exe_sha256"]
        .as_str()
        .context("В релизном манифесте нет SHA-256 для проверки обновления")?
        .to_ascii_lowercase();
    if info["asset_sha256"].as_str().is_some_and(|sha| !sha.eq_ignore_ascii_case(&signed_sha)) {
        bail!("SHA-256 EXE в релизном манифесте не совпадает с digest GitHub — установка отменена.");
    }
    let signed_size = manifest["exe_size"]
        .as_u64()
        .context("В релизном манифесте нет размера EXE")?;
    if info["asset_size"].as_u64().is_some_and(|size| size != signed_size) {
        bail!("Размер EXE в релизном манифесте не совпадает с размером asset GitHub — установка отменена.");
    }
    let url = info["download_url"].as_str().unwrap_or("");
    if !url.starts_with(RELEASE_DOWNLOAD_PREFIX) {
        bail!("Ссылка на обновление не принадлежит репозиторию {REPO}.");
    }
    let expected_sha = signed_sha;
    let expected_size = Some(signed_size);
    let response = client
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .context("Не удалось скачать обновление с GitHub")?;
    if !response.status().is_success() {
        bail!("GitHub вернул HTTP {} при скачивании обновления", response.status());
    }
    let bytes = response.bytes().await.context("Загрузка обновления прервалась")?;
    if expected_size.is_some_and(|size| size != bytes.len() as u64) {
        bail!("Размер скачанного обновления не совпадает с размером в релизе.");
    }
    let actual_sha = format!("{:x}", Sha256::digest(&bytes));
    if actual_sha != expected_sha {
        bail!("SHA-256 скачанного обновления не совпадает с релизом — установка отменена.");
    }

    let exe = std::env::current_exe().context("Не удалось определить путь к Kotodama.exe")?;
    let filename = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(ASSET_NAME);
    let backup = exe.with_file_name(format!("{filename}.kotodama-backup"));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let probe = exe.with_file_name(format!(
        ".kotodama-write-test-{}-{nonce}",
        std::process::id()
    ));
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .context("Нет прав на запись рядом с Kotodama.exe. Переместите программу в папку, доступную для записи.")?;
    let _ = fs::remove_file(&probe);
    let staged = write_staged_update(&exe, &expected_sha, &bytes)?;

    #[cfg(target_os = "windows")]
    if let Err(error) = spawn_restart_helper(
        &exe,
        &staged,
        &backup,
        &expected_sha,
        info["tag"].as_str().unwrap_or(""),
    ) {
        let _ = fs::remove_file(&staged);
        return Err(error);
    }

    let app_for_exit = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        app_for_exit.exit(0);
    });
    Ok(json!({
        "ok": true,
        "restarting": true,
        "version": info["latest_version"],
        "message": format!("Обновление {} скачано и проверено. Kotodama перезапускается…", info["latest_version"]),
    }))
}

pub async fn install_update(app: &AppHandle) -> Value {
    let result = install_update_inner(app).await;
    match result {
        Ok(value) => value,
        Err(err) => json!({ "ok": false, "error": format!("{err:#}") }),
    }
}

fn file_sha256_and_size(path: &Path) -> Result<(String, u64)> {
    use std::io::Read;
    let mut file = fs::File::open(path).context("Не удалось открыть файл ресурса")?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer).context("Не удалось прочитать файл ресурса")?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn safe_manifest_resource_path(relative: &str) -> Option<PathBuf> {
    use std::path::Component;
    let path = Path::new(relative);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(component, Component::ParentDir | Component::RootDir | Component::Prefix(_))
        })
    {
        return None;
    }
    Some(path.to_path_buf())
}

/// Compare the installed resources with the signed manifest of the latest
/// release. This is an IPC-diagnostics check; it never changes files.
pub async fn verify_resources(resources_dir: &Path) -> Value {
    let result = async {
        let client = api_client()?;
        let release = fetch_latest_release(&client).await?;
        let info = describe_release(&release)?;
        if !info["manifest_available"].as_bool().unwrap_or(false) {
            bail!("В последнем релизе нет подписанного релизного манифеста.");
        }
        let manifest = fetch_signed_manifest(
            &client,
            info["manifest_url"].as_str().unwrap_or(""),
            info["manifest_signature_url"].as_str().unwrap_or(""),
            info["tag"].as_str().unwrap_or(""),
        )
        .await?;
        let entries = manifest["resources"]
            .as_array()
            .context("В релизном манифесте нет списка ресурсов")?;
        let mut checked = 0usize;
        let mut missing = Vec::new();
        let mut mismatched = Vec::new();
        for entry in entries {
            let relative = entry["path"].as_str().unwrap_or("");
            let Some(relative_path) = safe_manifest_resource_path(relative) else {
                mismatched.push(format!("{relative} (небезопасный путь)"));
                continue;
            };
            checked += 1;
            let full = resources_dir.join(relative_path);
            match file_sha256_and_size(&full) {
                Ok((sha, size))
                    if sha.eq_ignore_ascii_case(entry["sha256"].as_str().unwrap_or(""))
                        && size == entry["size"].as_u64().unwrap_or(u64::MAX) => {}
                Ok(_) => mismatched.push(relative.to_string()),
                Err(_) => missing.push(relative.to_string()),
            }
        }
        Ok::<Value, anyhow::Error>(json!({
            "ok": missing.is_empty() && mismatched.is_empty(),
            "manifest_version": manifest["version"],
            "checked": checked,
            "missing": missing,
            "mismatched": mismatched,
            "message": if missing.is_empty() && mismatched.is_empty() {
                format!("Ресурсы соответствуют подписанному манифесту v{}", manifest["version"])
            } else {
                format!(
                    "Найдено проблем с ресурсами: {} отсутствует, {} отличается",
                    missing.len(),
                    mismatched.len()
                )
            },
        }))
    }
    .await;
    result.unwrap_or_else(|error| json!({ "ok": false, "error": format!("{error:#}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_with_v_prefix() {
        assert!(is_newer("v5.0.1", "5.0.0"));
        assert!(is_newer("v5.1.0", "5.0.9"));
        assert!(!is_newer("v5.0.0", "5.0.0"));
        assert!(!is_newer("v4.9.9", "5.0.0"));
        assert!(!is_newer("not-a-version", "5.0.0"));
    }

    #[test]
    fn release_info_selects_only_kotodama_exe_and_requires_digest() {
        let release = json!({
            "tag_name": "v9.9.9",
            "name": "Kotodama v9.9.9",
            "body": "Notes",
            "html_url": "https://github.com/FirstUnknown/Kotodama/releases/tag/v9.9.9",
            "assets": [
                {"name": "Kotodama_v5.0_Clean.zip", "size": 1, "browser_download_url": "https://github.com/FirstUnknown/Kotodama/releases/download/v9.9.9/Kotodama_v5.0_Clean.zip"},
                {"name": "Kotodama.exe", "size": 23, "browser_download_url": "https://github.com/FirstUnknown/Kotodama/releases/download/v9.9.9/Kotodama.exe", "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                {"name": MANIFEST_NAME, "size": 100, "browser_download_url": "https://github.com/FirstUnknown/Kotodama/releases/download/v9.9.9/Kotodama_release_manifest.json"},
                {"name": MANIFEST_SIG_NAME, "size": 128, "browser_download_url": "https://github.com/FirstUnknown/Kotodama/releases/download/v9.9.9/Kotodama_release_manifest.sig"}
            ]
        });
        let info = describe_release(&release).unwrap();
        assert_eq!(info["has_update"], true);
        assert_eq!(info["install_available"], true);
        assert_eq!(info["asset_name"], "Kotodama.exe");
        assert_eq!(info["asset_sha256"], "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");

        let mut no_digest = release.clone();
        no_digest["assets"][1].as_object_mut().unwrap().remove("digest");
        assert_eq!(describe_release(&no_digest).unwrap()["install_available"], false);

        let mut no_manifest = release.clone();
        no_manifest["assets"].as_array_mut().unwrap().remove(2);
        let info = describe_release(&no_manifest).unwrap();
        assert_eq!(info["install_available"], false);
        assert_eq!(info["manifest_available"], false);
    }

    #[test]
    fn signed_manifest_signature_rejects_tampering() {
        let manifest = b"kotodama-signed-manifest-test";
        let public = "79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664";
        let signature = "2908f04a6901eb462e72114bf3e6b17a5b0f1ad2ce7cca6158aa77549de1403b1f9b36cd932e8d06303e55e6366163fd8c25414e0b59d3dfbb036f895394350a";
        verify_manifest_signature(manifest, signature, public).unwrap();
        assert!(verify_manifest_signature(b"tampered", signature, public).is_err());
        assert!(verify_manifest_signature(manifest, &"00".repeat(64), public).is_err());
    }

    #[test]
    fn signed_manifest_requires_tag_hash_size_and_resources() {
        let good = json!({
            "schema": 1,
            "version": "9.9.9",
            "tag": "v9.9.9",
            "exe_sha256": "a".repeat(64),
            "exe_size": 23,
            "resources": [{"path": "ocr/model.onnx", "sha256": "b".repeat(64), "size": 10}]
        });
        validate_signed_manifest(&good, "v9.9.9").unwrap();
        assert!(validate_signed_manifest(&good, "v9.9.8").is_err());
        let mut bad = good.clone();
        bad["exe_sha256"] = json!("xyz");
        assert!(validate_signed_manifest(&bad, "v9.9.9").is_err());
        let mut bad = good.clone();
        bad["resources"] = json!([{"path": "a", "sha256": "b".repeat(64)}]);
        assert!(validate_signed_manifest(&bad, "v9.9.9").is_err());
    }

    #[test]
    fn manifest_resource_paths_must_stay_inside_resources_dir() {
        assert!(safe_manifest_resource_path("ocr/model.onnx").is_some());
        assert!(safe_manifest_resource_path("../Kotodama.exe").is_none());
        assert!(safe_manifest_resource_path("C:/Windows/win.ini").is_none());
        assert!(safe_manifest_resource_path("/etc/passwd").is_none());
    }

    #[test]
    fn sha256_helper_accepts_only_64_hex_digits() {
        assert!(valid_sha256_hex(&"a".repeat(64)));
        assert!(!valid_sha256_hex(&"a".repeat(63)));
        assert!(!valid_sha256_hex(&format!("{}g", "a".repeat(63))));
    }

    #[test]
    fn staged_update_is_created_new_with_hash_and_nonce_in_name() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_updater_stage_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&base).unwrap();
        let exe = base.join("Kotodama.exe");
        let sha = "b".repeat(64);
        let first = write_staged_update(&exe, &sha, b"first payload").unwrap();
        let second = write_staged_update(&exe, &sha, b"second payload").unwrap();
        assert_ne!(first, second, "every download must get a fresh create_new path");
        assert!(first.file_name().unwrap().to_string_lossy().contains(&sha[..16]));
        assert_eq!(fs::read(&first).unwrap(), b"first payload");
        assert_eq!(fs::read(&second).unwrap(), b"second payload");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn restart_helper_rechecks_hash_before_move_and_keeps_rollback_copy() {
        let target = Path::new(r"C:\Games\Kotodama\Kotodama.exe");
        let staged = Path::new(r"C:\Games\Kotodama\Kotodama.exe.old'quote");
        let backup = Path::new(r"C:\Games\Kotodama\Kotodama.exe.kotodama-backup");
        let sha = "a".repeat(64);
        let script = build_restart_script(
            target,
            staged,
            backup,
            &sha,
            "v9.9.9\r\nWrite-Host PWNED",
        );
        assert!(script.contains(&format!("$expected = '{sha}'")));
        assert!(
            script.find("Get-FileHash").unwrap() < script.find("Move-Item").unwrap(),
            "the staged file must be hashed again before the helper moves it"
        );
        assert!(script.contains("Copy-Item -LiteralPath $target -Destination $backup"));
        assert!(script.contains("Copy-Item -LiteralPath $backup -Destination $target"));
        assert!(script.contains(".old''quote"), "PowerShell single quotes must be escaped");
        assert!(!script.lines().any(|line| line.contains("Write-Host PWNED")));
    }
}
