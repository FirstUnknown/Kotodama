use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::sleep;

#[derive(Debug, Clone, Copy)]
pub struct LlamaLaunchConfig {
    pub gpu_layers: i32,
    pub ctx_size: u32,
    pub batch_size: u32,
    pub parallel: u32,
    pub threads: u32,
    pub flash_attn: bool,
}

impl LlamaLaunchConfig {
    /// Compute safe VRAM-aware llama-server parameters for RTX / CPU profiles.
    pub fn from_hardware(vram_gb: f64, model_size_gb: f64, use_gpu: bool, profile: &str, threads: u32) -> Self {
        let auto_layers = if !use_gpu || vram_gb <= 0.5 {
            0
        } else if vram_gb >= model_size_gb + 2.0 {
            999
        } else {
            ((vram_gb / (model_size_gb.max(1.0) + 1.5)) * 40.0).round() as i32
        };

        let (ctx_size, batch_size, parallel) = match profile {
            "eco" | "fast" => (4096, 512, 1),
            "balanced" => {
                if vram_gb >= model_size_gb + 4.5 && vram_gb >= 12.0 {
                    (12288, 512, 3)
                } else {
                    (8192, 512, 2)
                }
            }
            "turbo" | "ultra" => {
                if vram_gb >= model_size_gb + 6.0 && vram_gb >= 12.0 {
                    (16384, 1024, 4)
                } else {
                    (8192, 1024, 2)
                }
            }
            _ => {
                if vram_gb >= model_size_gb + 6.0 && vram_gb >= 12.0 {
                    (16384, 1024, 4)
                } else if vram_gb >= model_size_gb + 2.5 && vram_gb >= 10.0 {
                    (8192, 512, 2)
                } else {
                    (4096, 512, 1)
                }
            }
        };

        Self {
            gpu_layers: auto_layers,
            ctx_size,
            batch_size,
            parallel,
            threads: if threads == 0 { 6 } else { threads },
            flash_attn: auto_layers > 0,
        }
    }
}

pub struct LlamaServerProcess {
    pub child: Child,
    pub base_url: String,
    pub port: u16,
    pub parallel: u32,
    pub threads: u32,
    pub ctx_size: u32,
    pub model_path: PathBuf,
    pub use_gpu: bool,
}

impl Drop for LlamaServerProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl LlamaServerProcess {
    pub fn find_binary(tools_dir: &Path) -> Option<PathBuf> {
        let candidates = [
            tools_dir.join("llama.cpp").join("llama-server.exe"),
            tools_dir.join("llama-server.exe"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    pub async fn start(
        tools_dir: &Path,
        model_path: &Path,
        port: u16,
        cfg: LlamaLaunchConfig,
    ) -> Result<Self> {
        Self::start_cancellable(tools_dir, model_path, port, cfg, None).await
    }

    pub async fn start_cancellable(
        tools_dir: &Path,
        model_path: &Path,
        port: u16,
        cfg: LlamaLaunchConfig,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Self> {
        let Some(exe) = Self::find_binary(tools_dir) else {
            bail!("Не найден llama-server.exe в {}", tools_dir.display());
        };
        if !model_path.is_file() {
            bail!("Файл GGUF модели не найден: {}", model_path.display());
        }

        let bind_port = if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            port
        } else {
            std::net::TcpListener::bind("127.0.0.1:0")
                .map(|l| l.local_addr().map(|a| a.port()).unwrap_or(port))
                .unwrap_or(port)
        };

        let mut cmd = Command::new(&exe);
        cmd.arg("-m")
            .arg(model_path)
            .args(["--host", "127.0.0.1"])
            .args(["--port", &bind_port.to_string()])
            .args(["-ngl", &cfg.gpu_layers.to_string()])
            .args(["-c", &cfg.ctx_size.to_string()])
            .args(["-b", &cfg.batch_size.to_string()])
            .args(["-np", &cfg.parallel.to_string()])
            .args(["-t", &cfg.threads.to_string()])
            .args(["--reasoning", "off"])
            .args(["--reasoning-budget", "0"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if cfg.flash_attn {
            cmd.args(["-fa", "on"]);
        }

        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", exe.display()))?;

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        if let Some(err_stream) = child.stderr.take() {
            let tail_ref = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let t = line.trim();
                    if !t.is_empty()
                        && let Ok(mut guard) = tail_ref.lock()
                    {
                        if guard.len() > 800 {
                            guard.clear();
                        }
                        if !guard.is_empty() {
                            guard.push('\n');
                        }
                        guard.push_str(t);
                    }
                }
            });
        }

        let base_url = format!("http://127.0.0.1:{bind_port}/v1");
        let health_url = format!("http://127.0.0.1:{bind_port}/health");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;

        let mut ready = false;
        for _ in 0..90 {
            if let Some(flag) = cancel
                && flag.load(std::sync::atomic::Ordering::SeqCst)
            {
                let _ = child.kill().await;
                bail!("Запуск локальной модели отменён");
            }
            if let Ok(Some(exit_st)) = child.try_wait() {
                let err_msg = stderr_tail
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                let tail: String = err_msg.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
                if tail.is_empty() {
                    bail!("llama-server завершился с ошибкой ({exit_st})");
                } else {
                    bail!("llama-server завершился ({exit_st}): {tail}");
                }
            }
            if let Ok(resp) = client.get(&health_url).send().await
                && resp.status().is_success()
            {
                ready = true;
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }

        if !ready {
            let _ = child.kill().await;
            bail!("llama-server не вышел на готовность на порту {bind_port}");
        }

        Ok(Self {
            child,
            base_url,
            port: bind_port,
            parallel: cfg.parallel,
            threads: cfg.threads,
            ctx_size: cfg.ctx_size,
            model_path: model_path.to_path_buf(),
            use_gpu: cfg.gpu_layers > 0,
        })
    }

    pub async fn stop(&mut self) {
        let _ = self.child.kill().await;
    }
}
