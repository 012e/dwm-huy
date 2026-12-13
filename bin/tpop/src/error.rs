use std::process::ExitStatus;

#[derive(Debug, thiserror::Error)]
pub enum TpopError {
	#[error("failed to execute tmux: {0}")]
	Io(#[from] std::io::Error),
	#[error("tmux `{command}` exited with {status}{}", format_stderr(.stderr))]
	TmuxFailed {
		command: String,
		status: ExitStatus,
		stderr: String,
	},
	#[error("unexpected tmux output: {0}")]
	InvalidOutput(String),
	#[error("cannot kill popups while in popup mode")]
	NotInNormalMode,
}

fn format_stderr(stderr: &str) -> String {
	let trimmed = stderr.trim();
	if trimmed.is_empty() {
		String::new()
	} else {
		format!(": {trimmed}")
	}
}

pub type Result<T> = std::result::Result<T, TpopError>;
