use std::process::Stdio;
use tablica_protocol::protocol::{AgentMessage, OutputStream, ShellKind};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use uuid::Uuid;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

const MAX_CHUNK_BYTES: usize = 4096;

/// Koduje bajty do standardowego alfabetu Base64 (RFC 4648).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Koduje skrypt PowerShell do UTF-16LE Base64 wymaganego przez `-EncodedCommand`,
/// wyciszając strumień postępu CLIXML i wymuszając wyjście konsoli w UTF-8 dla zachowania polskich znaków.
pub fn encode_powershell_utf16_b64(script: &str) -> String {
    let wrapped = format!(
        "$ProgressPreference = 'SilentlyContinue'; try {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}; $OutputEncoding = [System.Text.Encoding]::UTF8; {script}"
    );
    let mut utf16le = Vec::with_capacity(wrapped.len() * 2);
    for unit in wrapped.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    encode_base64(&utf16le)
}

/// Uruchamia skrypt PowerShell lub CMD w kontekście usługi (`SYSTEM`)
/// i strumieniuje wyjście w czasie rzeczywistym na kanał WebSocket.
pub async fn run_system_shell(
    request_id: String,
    shell: ShellKind,
    script: String,
    timeout_secs: u64,
    ws_tx: mpsc::Sender<AgentMessage>,
) {
    let clamped_timeout = timeout_secs.clamp(1, 3600);
    let mut temp_cmd_file = None;

    let mut cmd = match shell {
        ShellKind::PowerShell => {
            let encoded = encode_powershell_utf16_b64(&script);
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &encoded,
            ]);
            c
        }
        ShellKind::Cmd => {
            let tmp_path = std::env::temp_dir().join(format!("tablica_sys_{}.cmd", Uuid::new_v4()));
            let bat_content = format!("@echo off\r\nchcp 65001 >nul\r\n{script}\r\n");
            if let Err(err) = tokio::fs::write(&tmp_path, bat_content.as_bytes()).await {
                let _ = ws_tx
                    .send(AgentMessage::ShellOutput {
                        request_id,
                        stream: OutputStream::Stderr,
                        chunk: format!("Błąd przygotowania skryptu CMD: {err}\n"),
                        finished: true,
                        exit_code: Some(-1),
                    })
                    .await;
                return;
            }
            let mut c = Command::new("cmd.exe");
            c.arg("/D").arg("/Q").arg("/C").arg(&tmp_path);
            temp_cmd_file = Some(tmp_path);
            c
        }
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW.0);

    let mut child = match cmd.spawn() {
        Ok(ch) => ch,
        Err(err) => {
            cleanup_temp(&temp_cmd_file).await;
            let _ = ws_tx
                .send(AgentMessage::ShellOutput {
                    request_id,
                    stream: OutputStream::Stderr,
                    chunk: format!("Nie udało się uruchomić powłoki: {err}\n"),
                    finished: true,
                    exit_code: Some(-1),
                })
                .await;
            return;
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let out_task = stdout.map(|s| {
        tokio::spawn(stream_pipe_output(
            s,
            request_id.clone(),
            OutputStream::Stdout,
            ws_tx.clone(),
        ))
    });
    let err_task = stderr.map(|s| {
        tokio::spawn(stream_pipe_output(
            s,
            request_id.clone(),
            OutputStream::Stderr,
            ws_tx.clone(),
        ))
    });

    let wait_res = tokio::time::timeout(
        std::time::Duration::from_secs(clamped_timeout),
        child.wait(),
    )
    .await;

    let (exit_code, timed_out) = match wait_res {
        Ok(Ok(status)) => (status.code(), false),
        Ok(Err(_)) => (Some(-1), false),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            (None, true)
        }
    };

    if let Some(t) = out_task {
        let _ = t.await;
    }
    if let Some(t) = err_task {
        let _ = t.await;
    }

    cleanup_temp(&temp_cmd_file).await;

    let final_chunk = if timed_out {
        format!("[Przekroczono limit czasu wykonania: {clamped_timeout}s]\n")
    } else {
        String::new()
    };
    let final_stream = if timed_out {
        OutputStream::Stderr
    } else {
        OutputStream::Stdout
    };

    let _ = ws_tx
        .send(AgentMessage::ShellOutput {
            request_id,
            stream: final_stream,
            chunk: final_chunk,
            finished: true,
            exit_code,
        })
        .await;
}

async fn cleanup_temp(path: &Option<std::path::PathBuf>) {
    if let Some(p) = path {
        let _ = tokio::fs::remove_file(p).await;
    }
}

async fn stream_pipe_output<R: AsyncRead + Unpin>(
    mut reader: R,
    request_id: String,
    stream: OutputStream,
    ws_tx: mpsc::Sender<AgentMessage>,
) {
    let mut read_buf = [0u8; MAX_CHUNK_BYTES];
    let mut pending = Vec::new();

    loop {
        match reader.read(&mut read_buf).await {
            Ok(0) => break,
            Ok(n) => {
                pending.extend_from_slice(&read_buf[..n]);
                let text = drain_valid_utf8(&mut pending, false);
                if !text.is_empty() {
                    let _ = ws_tx
                        .send(AgentMessage::ShellOutput {
                            request_id: request_id.clone(),
                            stream,
                            chunk: text,
                            finished: false,
                            exit_code: None,
                        })
                        .await;
                }
            }
            Err(_) => break,
        }
    }

    if !pending.is_empty() {
        let rest = drain_valid_utf8(&mut pending, true);
        if !rest.is_empty() {
            let _ = ws_tx
                .send(AgentMessage::ShellOutput {
                    request_id,
                    stream,
                    chunk: rest,
                    finished: false,
                    exit_code: None,
                })
                .await;
        }
    }
}

/// Wyodrębnia kompletne znaki UTF-8 z bufora, pozostawiając ewentualny ucięty znak wielobajtowy na końcu.
pub fn drain_valid_utf8(pending: &mut Vec<u8>, flush_all: bool) -> String {
    let mut out = String::new();
    let mut consumed = 0usize;

    while consumed < pending.len() {
        match std::str::from_utf8(&pending[consumed..]) {
            Ok(valid) => {
                out.push_str(valid);
                consumed = pending.len();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&pending[consumed..consumed + valid_len])
                    {
                        out.push_str(valid);
                    }
                    consumed += valid_len;
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        consumed += bad_len;
                    }
                    None => {
                        if flush_all {
                            out.push('\u{FFFD}');
                            consumed = pending.len();
                        }
                        break;
                    }
                }
            }
        }
    }

    pending.drain(..consumed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_utf8_streaming_boundary() {
        assert_eq!(encode_base64(b"Tablica"), "VGFibGljYQ==");
        let b64 = encode_powershell_utf16_b64("Write-Output 'Żółć'");
        assert!(!b64.is_empty());

        let polish = "Zażółć".as_bytes().to_vec();
        let mut buf = polish[..3].to_vec();
        let part1 = drain_valid_utf8(&mut buf, false);
        assert_eq!(part1, "Za");
        assert_eq!(buf.len(), 1);
        buf.extend_from_slice(&polish[3..]);
        let part2 = drain_valid_utf8(&mut buf, true);
        assert_eq!(part2, "żółć");
        assert!(buf.is_empty());
    }

    #[test]
    fn powershell_invocation_emits_zero_clixml_on_stderr() {
        use std::os::windows::process::CommandExt;

        let encoded = encode_powershell_utf16_b64("Write-Output 'TABLICA_CLEAN_OUT'");
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                &encoded,
            ])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .expect("spawn powershell.exe");
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stdout.contains("TABLICA_CLEAN_OUT"), "stdout={stdout:?}");
        assert!(
            stderr.trim().is_empty() && !stderr.contains("CLIXML"),
            "unexpected stderr={stderr:?}"
        );
    }
}
