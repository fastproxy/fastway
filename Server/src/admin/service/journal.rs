use super::{Report, SERVICE, command};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    signal::unix::{SignalKind, signal},
    time::timeout,
};

fn number(row: &Value, field: &str) -> Option<u64> {
    row[field].as_str()?.parse().ok()
}

fn entry(line: &[u8]) -> Result<(String, Value)> {
    let row: Value =
        serde_json::from_slice(line).context("Cannot decode service journal record.")?;
    let timestamp = number(&row, "__REALTIME_TIMESTAMP");
    let pid = number(&row, "_PID");
    let message: String = row["MESSAGE"]
        .as_str()
        .unwrap_or("[non-text entry]")
        .chars()
        .take(4096)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let date = timestamp
        .and_then(|us| time::OffsetDateTime::from_unix_timestamp((us / 1_000_000) as i64).ok())
        .map(|t| {
            format!(
                "{} {:02}:{:02}:{:02} UTC",
                t.date(),
                t.hour(),
                t.minute(),
                t.second()
            )
        })
        .unwrap_or_default();
    let text = format!("{date} [{}] {message}", pid.unwrap_or_default());
    Ok((
        text,
        json!({"timestamp_us":timestamp,"pid":pid,"priority":number(&row,"PRIORITY"),"message":message}),
    ))
}

pub(super) async fn logs(lines: u16, follow: bool, json: bool) -> Result<Option<Report>> {
    let mut cmd = command("/usr/bin/journalctl");
    cmd.args([
        "--no-pager",
        "--quiet",
        "--output=json",
        "--output-fields=MESSAGE,PRIORITY,_PID",
        "--unit",
        SERVICE,
        "--lines",
    ])
    .arg(lines.to_string())
    .stdout(Stdio::piped());
    if follow {
        cmd.arg("--follow");
    }
    let mut stop = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut disconnect = signal(SignalKind::hangup())?;
    let mut child = cmd
        .spawn()
        .context("Cannot start journalctl on the gateway.")?;
    let mut output = BufReader::new(child.stdout.take().context("Cannot open journal stream.")?);
    let mut logs = Vec::new();
    let mut text = String::new();
    let read = async {
        let mut line = Vec::new();
        loop {
            line.clear();
            if (&mut output)
                .take(65537)
                .read_until(b'\n', &mut line)
                .await?
                == 0
            {
                break;
            }
            ensure!(
                line.len() <= 65536,
                "Journal record exceeds the size limit."
            );
            let (description, record) = entry(&line)?;
            if follow {
                Report::new(description, json!({"entry":record})).emit(json)?;
            } else {
                ensure!(
                    logs.len() < usize::from(lines),
                    "Unexpected number of journal entries."
                );
                logs.push(record);
                text.push_str(&description);
                text.push('\n');
            }
        }
        ensure!(
            child.wait().await?.success(),
            "Cannot read the service journal. Check journal permissions."
        );
        Ok::<_, anyhow::Error>(())
    };
    if follow {
        tokio::select! {
            result=read=>result?,
            _=stop.recv()=>{},
            _=disconnect.recv()=>{},
            _=interrupt.recv()=>{},
        }
        let _ = child.kill().await;
        return Ok(None);
    }
    timeout(Duration::from_secs(20), read)
        .await
        .context("Service journal request timed out.")??;
    if logs.is_empty() {
        text = "No journal entries.".into();
    }
    Ok(Some(Report::new(text, json!({"logs":logs}))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_keep_only_service_data_and_strip_terminal_controls() -> Result<()> {
        let (line,row)=entry(br#"{"MESSAGE":"hello\u001b[2J\nnext","_PID":"24","PRIORITY":"5","_CMDLINE":"hidden","__REALTIME_TIMESTAMP":"1700000000000000"}"#)?;
        assert_eq!(row["message"], "hello [2J next");
        assert_eq!(row["pid"], 24);
        assert!(!row.to_string().contains("hidden"));
        assert!(!line.contains('\n'));
        assert!(entry(b"invalid").is_err());
        Ok(())
    }
}
