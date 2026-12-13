use crate::{error::Result, tmux::commands::run_tmux};

pub struct PopupConfig {
	pub command: Option<Vec<String>>,
	pub path: String,
	pub height: Option<usize>,
	pub width: Option<usize>,
}

pub fn open_popup(
	PopupConfig {
		command,
		path,
		width,
		height,
	}: PopupConfig,
) -> Result<()> {
	let mut args = vec!["popup".to_owned(), "-d".to_owned(), path];

	if let Some(width) = width {
		args.push("-w".to_owned());
		args.push(format!("{width}%"));
	}

	if let Some(height) = height {
		args.push("-h".to_owned());
		args.push(format!("{height}%"));
	}

	if let Some(command) = command {
		args.push("-E".to_owned());
		args.extend(command);
	}

	run_tmux(&args)
}
