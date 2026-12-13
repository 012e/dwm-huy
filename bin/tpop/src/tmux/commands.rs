use std::{
	ffi::OsStr,
	process::{Command, Stdio},
};

use crate::error::{Result, TpopError};

fn command_label<I, S>(args: I) -> String
where
	I: IntoIterator<Item = S>,
	S: AsRef<OsStr>,
{
	args.into_iter()
		.next()
		.map(|s| s.as_ref().to_string_lossy().into_owned())
		.unwrap_or_else(|| "tmux".to_owned())
}

pub fn run_tmux<I, S>(args: I) -> Result<()>
where
	I: IntoIterator<Item = S>,
	S: AsRef<OsStr>,
{
	let args: Vec<_> = args
		.into_iter()
		.map(|s| s.as_ref().to_os_string())
		.collect();
	let output = Command::new("tmux").args(&args).output()?;
	if !output.status.success() {
		return Err(TpopError::TmuxFailed {
			command: command_label(&args),
			status: output.status,
			stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
		});
	}
	Ok(())
}

pub fn run_tmux_output<I, S>(args: I) -> Result<String>
where
	I: IntoIterator<Item = S>,
	S: AsRef<OsStr>,
{
	let args: Vec<_> = args
		.into_iter()
		.map(|s| s.as_ref().to_os_string())
		.collect();
	let output = Command::new("tmux").args(&args).output()?;
	if !output.status.success() {
		return Err(TpopError::TmuxFailed {
			command: command_label(&args),
			status: output.status,
			stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
		});
	}
	Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_tmux_check<I, S>(args: I) -> Result<bool>
where
	I: IntoIterator<Item = S>,
	S: AsRef<OsStr>,
{
	let status = Command::new("tmux")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.args(args)
		.status()?;
	Ok(status.success())
}

pub fn get_current_session_property(property: &str) -> Result<String> {
	let stdout = run_tmux_output(["display-message", "-p", property])?;
	Ok(stdout.trim().to_owned())
}

pub fn detach_client() -> Result<()> {
	run_tmux(["detach"])
}

pub fn new_window(path: &str) -> Result<()> {
	run_tmux(["new-window", "-c", path])
}

pub fn new_window_in_session(target: &str, path: &str, name: &str, command: &str) -> Result<()> {
	run_tmux(["new-window", "-t", target, "-c", path, "-n", name, command])
}

pub fn set_hook(target: &str, hook: &str, command: &str) -> Result<()> {
	run_tmux(["set-hook", "-t", target, hook, command])
}

pub fn create_popup_session(
	popup_session_name: &str,
	path: &str,
	parent_session_id: &str,
	parent_window_id: &str,
) -> Result<()> {
	let exact_target = format!("={popup_session_name}:");
	run_tmux([
		"new-session",
		"-d",
		"-s",
		popup_session_name,
		"-c",
		path,
		";",
		"set-option",
		"-t",
		&exact_target,
		"destroy-unattached",
		"off",
		";",
		"set-option",
		"-t",
		&exact_target,
		"@tpop_parent_session",
		parent_session_id,
		";",
		"set-option",
		"-t",
		&exact_target,
		"@tpop_parent_window",
		parent_window_id,
	])
}

pub fn move_window(src_session: &str, window_index: &str, dest_session: &str) -> Result<()> {
	let src = format!("={src_session}:{window_index}");
	let dest = format!("={dest_session}:");
	run_tmux(["move-window", "-s", &src, "-t", &dest])
}

pub fn kill_session_by_session_name(session_name: &str) -> Result<bool> {
	let target = format!("={session_name}");
	run_tmux_check(["kill-session", "-t", &target])
}

pub fn kill_sessions_batch(session_names: &[&str]) -> Result<()> {
	if session_names.is_empty() {
		return Ok(());
	}
	let mut args: Vec<String> = Vec::with_capacity(session_names.len() * 4);
	for (i, name) in session_names.iter().enumerate() {
		if i > 0 {
			args.push(";".to_owned());
		}
		args.push("kill-session".to_owned());
		args.push("-t".to_owned());
		args.push(format!("={name}"));
	}
	run_tmux(&args)
}

pub fn query_sessions_and_windows() -> Result<Option<String>> {
	let output = Command::new("tmux")
		.stderr(Stdio::null())
		.args([
			"list-sessions",
			"-F",
			"S\t#{session_name}\t#{session_id}\t#{@tpop_parent_session}\t#{@tpop_parent_window}",
			";",
			"list-windows",
			"-a",
			"-F",
			"W\t#{session_id}\t#{window_id}",
		])
		.output()?;
	if !output.status.success() {
		return Ok(None);
	}
	Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned()))
}

pub fn kill_current_window() -> Result<()> {
	run_tmux(["kill-window"])
}

pub fn has_session(session_name: &str) -> Result<bool> {
	let target = format!("={session_name}");
	run_tmux_check(["has-session", "-t", &target])
}
