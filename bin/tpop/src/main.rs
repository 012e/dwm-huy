mod error;
mod session;
mod tmux;

use std::process::exit;

use clap::{Parser, Subcommand};

use crate::{error::Result, session::Session};

#[derive(Parser, Debug)]
struct Args {
	#[clap(subcommand)]
	pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
	Toggle,
	Show,
	Hide,
	Create,
	KillWindow,
	Run {
		#[clap(short, long, default_value_t = false)]
		silent: bool,

		#[arg(required = true)]
		command: String,

		name: Option<String>,
	},
	Digest,
	/// Garbage-collect orphaned popup sessions whose parent session or window no longer exists
	Gc,
}

fn shell_single_quote(s: &str) -> String {
	format!("'{}'", s.replace('\'', "'\\''"))
}

fn wrap_command(command: &str) -> String {
	format!(
		"bash -c 'eval \"$1\"; read' _ {}",
		shell_single_quote(command)
	)
}

fn run(command: Commands) -> Result<()> {
	match command {
		Commands::Toggle => Session::current()?.toggle_popup(),
		Commands::Create => Session::current()?.ensure_popup_session_exist(),
		Commands::Show => Session::current()?.show_popup(),
		Commands::Hide => Session::current()?.hide_popup(),
		Commands::Run {
			command,
			silent,
			name,
		} => {
			let session = Session::current()?;
			session.spawn_command_window(session::NewCommandPaneConfig {
				command: wrap_command(&command),
				path: session.current_path.clone(),
				silent,
				name,
			})
		}
		Commands::KillWindow => Session::current()?.kill_current_window_and_popups(),
		Commands::Digest => Session::current()?.convert_pane_to_popup(),
		Commands::Gc => {
			session::gc_orphan_popups()?;
			Ok(())
		}
	}
}

fn error_prefix(command: &Commands) -> &'static str {
	match command {
		Commands::Toggle => "Couldn't toggle popup",
		Commands::Create => "Couldn't create popup session",
		Commands::Show => "Couldn't show popup",
		Commands::Hide => "Couldn't hide popup",
		Commands::Run { .. } => "Error while running command",
		Commands::KillWindow => "Couldn't kill current window and popups",
		Commands::Digest => "Couldn't convert pane to popup",
		Commands::Gc => "Couldn't garbage-collect popups",
	}
}

fn main() {
	// Zero-overhead fast path for tmux hook invocations (`tpop gc`)
	let mut raw_args = std::env::args_os();
	if raw_args.next().is_some()
		&& raw_args.next().as_deref() == Some(std::ffi::OsStr::new("gc"))
		&& raw_args.next().is_none()
	{
		if let Err(e) = session::gc_orphan_popups() {
			eprintln!("Couldn't garbage-collect popups: {e}");
			exit(1);
		}
		return;
	}

	let args = Args::parse();
	let prefix = error_prefix(&args.command);
	if let Err(e) = run(args.command) {
		eprintln!("{prefix}: {e}");
		exit(1);
	}
}

#[cfg(test)]
mod tests {
	use std::process::{Command, Stdio};

	use super::*;

	#[test]
	fn wrap_command_escapes_single_quotes_and_metacharacters() {
		let cmd = r#"printf '%s\n' "it's $(echo safe)" 'a'\''b' ; echo done"#;
		let wrapped = wrap_command(cmd);
		assert_eq!(
			wrapped,
			r#"bash -c 'eval "$1"; read' _ 'printf '\''%s\n'\'' "it'\''s $(echo safe)" '\''a'\''\'\'''\''b'\'' ; echo done'"#
		);

		let output = Command::new("sh")
			.arg("-c")
			.arg(&wrapped)
			.stdin(Stdio::null())
			.output()
			.expect("execute wrapped command via sh");
		assert_eq!(
			String::from_utf8_lossy(&output.stdout),
			"it's safe\na'b\ndone\n"
		);
	}

	#[test]
	fn wrap_command_prevents_quote_breakout_injection() {
		let injected = "echo ok'; echo INJECTED_OUTSIDE #";
		let wrapped = wrap_command(injected);
		// The entire user string is safely single-quoted as positional $1,
		// so outer `sh -c` cannot break out of the `bash -c` wrapper.
		assert!(wrapped.starts_with("bash -c 'eval \"$1\"; read' _ '"));
		assert!(wrapped.ends_with('\''));

		let output = Command::new("sh")
			.arg("-c")
			.arg(&wrapped)
			.stdin(Stdio::null())
			.output()
			.expect("execute wrapped command via sh");
		// Because the unmatched quote is inside bash's eval rather than breaking out
		// of the outer sh, INJECTED_OUTSIDE is never executed.
		assert!(!String::from_utf8_lossy(&output.stdout).contains("INJECTED_OUTSIDE"));
	}
}
