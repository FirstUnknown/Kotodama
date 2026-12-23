use std::fs;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

const REPO: &str = "FirstUnknown/Kotodama";
const RELEASE_API: &str = "https://api.github.com/repos/FirstUnknown/Kotodama/releases/latest";
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/FirstUnknown/Kotodama/releases/download/";
const ASSET_NAME: &str = "Kotodama.exe";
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
    release
        .get("assets")?
        .as_array()?
        .iter()
        .find(|asset| asset.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(ASSET_NAME)))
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
    let sha256 = asset.and_then(sha256_from_release);
    let download_url = asset
        .and_then(|a| a.get("browser_download_url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let safe_url = download_url.starts_with(RELEASE_DOWNLOAD_PREFIX);
    let install_available = has_update && asset.is_some() && sha256.is_some() && safe_url;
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

#[cfg(target_os = "windows")]
fn spawn_restart_helper(target: &std::path::Path, staged: &std::path::Path, tag: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;

    let mut script = r#"$ErrorActionPreference = 'SilentlyContinue'
$oldPid = __PID__
for ($i = 0; $i -lt 80; $i++) {
  if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) { break }
  Start-Sleep -Milliseconds 500
}
$target = '__TARGET__'
$staged = '__STAGED__'
$moved = $false
for ($i = 0; $i -lt 120; $i++) {
  try {
    if (Test-Path -LiteralPath $staged) {
      Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop
      $moved = $true
      break
    }
  } catch {}
  Start-Sleep -Milliseconds 500
}
if ($moved) {
  Start-Process -FilePath $target -WorkingDirectory (Split-Path -Parent $target)
  Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
  exit 0
}
exit 1
"#
    .replace("__PID__", &std::process::id().to_string())
    .replace("__TARGET__", &quote_powershell(&target.display().to_string()))
    .replace("__STAGED__", &quote_powershell(&staged.display().to_string()));
    let marker = format!("# Kotodama update {tag}\r\n");
    script = format!("{marker}{script}");
    let script_path = std::env::temp_dir().join(format!("kotodama_update_{}.ps1", std::process::id()));
    let mut body = Vec::with_capacity(script.len() + 3);
    body.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    body.extend_from_slice(script.as_bytes());
    fs::write(&script_path, body).context("Не удалось записать скрипт перезапуска обновления")?;

    let mut command = std::process::Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x08000000);
    command.spawn().context("Не удалось запустить скрипт перезапуска обновления")?;
    Ok(())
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
        bail!("В последнем релизе нет подходящего Kotodama.exe с SHA-256. Скачайте обновление вручную со страницы Releases.");
    }
    let url = info["download_url"].as_str().unwrap_or("");
    if !url.starts_with(RELEASE_DOWNLOAD_PREFIX) {
        bail!("Ссылка на обновление не принадлежит репозиторию {REPO}.");
    }
    let expected_sha = info["asset_sha256"]
        .as_str()
        .context("В релизе нет SHA-256 для проверки обновления")?
        .to_ascii_lowercase();
    let expected_size = info["asset_size"].as_u64();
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
    let staged = exe.with_file_name(format!("{filename}.kotodama-update"));
    let probe = exe.with_file_name(".kotodama-write-test");
    fs::write(&probe, b"test")
        .context("Нет прав на запись рядом с Kotodama.exe. Переместите программу в папку, доступную для записи.")?;
    let _ = fs::remove_file(&probe);
    fs::write(&staged, &bytes).context("Не удалось сохранить скачанное обновление")?;

    #[cfg(target_os = "windows")]
    spawn_restart_helper(&exe, &staged, info["tag"].as_str().unwrap_or(""))?;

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
                {"name": "Kotodama.exe", "size": 23, "browser_download_url": "https://github.com/FirstUnknown/Kotodama/releases/download/v9.9.9/Kotodama.exe", "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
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
    }
}
