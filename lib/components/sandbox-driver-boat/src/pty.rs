//! Terminals: an SSH channel with a pty request and window-change.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use russh::{ChannelMsg, ChannelWriteHalf, client};
use sandbox_driver::{BASH_ENV_VAR, Pty, PtyOptions, PtySession, PtySize, Result};
use tokio::sync::{Mutex, mpsc};

use crate::exec::shell_quote;
use crate::ssh::{ChannelLease, LeasedChannel, SshPool, ssh_error};

const TERM: &str = "xterm-256color";

pub(crate) struct BoatPty {
    ssh:         Arc<SshPool>,
    working_dir: String,
}

impl BoatPty {
    pub(crate) fn new(ssh: Arc<SshPool>, working_dir: &str) -> Self {
        Self {
            ssh,
            working_dir: working_dir.to_owned(),
        }
    }

    fn command(&self, options: &PtyOptions) -> String {
        let dir = match options.working_dir.as_deref() {
            Some(dir) if dir.starts_with('/') => dir.to_owned(),
            Some(dir) if !dir.is_empty() => {
                format!("{}/{dir}", self.working_dir.trim_end_matches('/'))
            }
            _ => self.working_dir.clone(),
        };
        let mut env: BTreeMap<String, String> = options.env.clone();
        env.entry("TERM".to_owned())
            .or_insert_with(|| TERM.to_owned());
        env.remove(BASH_ENV_VAR);
        let assignments = env
            .iter()
            .filter(|(key, _)| !key.is_empty() && !key.contains('='))
            .map(|(key, value)| shell_quote(&format!("{key}={value}")))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "cd -- {} 2>/dev/null || cd; exec env {assignments} bash -l",
            shell_quote(&dir)
        )
    }
}

#[async_trait]
impl Pty for BoatPty {
    async fn open(&self, options: &PtyOptions) -> Result<Box<dyn PtySession>> {
        let LeasedChannel { channel, lease } = self.ssh.channel().await?;
        channel
            .request_pty(
                true,
                TERM,
                u32::from(options.size.cols),
                u32::from(options.size.rows),
                0,
                0,
                &[],
            )
            .await
            .map_err(|error| ssh_error("requesting a terminal", error))?;
        channel
            .exec(true, self.command(options).into_bytes())
            .await
            .map_err(|error| ssh_error("starting a terminal shell", error))?;
        let (mut read, write) = channel.split();
        let (output_tx, output_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        // Take every message at once: a channel that is not read stalls the
        // connection it shares.
        tokio::spawn(async move {
            while let Some(message) = read.wait().await {
                match message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }
                        if output_tx.send(data.to_vec()).is_err() =>
                    {
                        break;
                    }
                    ChannelMsg::Close | ChannelMsg::Failure => break,
                    _ => {}
                }
            }
        });
        Ok(Box::new(BoatPtySession {
            write,
            output: Mutex::new(output_rx),
            _lease: lease,
        }))
    }
}

struct BoatPtySession {
    write:  ChannelWriteHalf<client::Msg>,
    output: Mutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    _lease: ChannelLease,
}

#[async_trait]
impl PtySession for BoatPtySession {
    async fn write_input(&self, bytes: &[u8]) -> Result<()> {
        self.write
            .data_bytes(bytes.to_vec())
            .await
            .map_err(|error| ssh_error("writing terminal input", error))
    }

    async fn read_output(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.output.lock().await.recv().await)
    }

    async fn resize(&self, size: PtySize) -> Result<()> {
        self.write
            .window_change(u32::from(size.cols), u32::from(size.rows), 0, 0)
            .await
            .map_err(|error| ssh_error("resizing the terminal", error))
    }

    async fn close(&self) -> Result<()> {
        let _ = self.write.eof().await;
        self.write
            .close()
            .await
            .map_err(|error| ssh_error("closing the terminal", error))
    }
}
