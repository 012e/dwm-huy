use std::{
	io,
	process::{Command, Stdio},
};

pub fn new_session_detached(name: &str, create_new: bool) -> Result<(), io::Error> {
	let mut cmd = Command::new("tmux");
	cmd.arg("new-session").arg("-d").arg("-s").arg(name);
	if !create_new {
		cmd.arg("-A");
	}
	cmd.status()?;
	Ok(())
}

pub fn new_session(name: &str, create_new: bool) -> Result<(), io::Error> {
	let mut cmd = Command::new("tmux");
	cmd.arg("new-session").arg("-s").arg(name);
	if !create_new {
		cmd.arg("-A");
	}
	cmd.status()?;
	Ok(())
}

pub fn run_command(command: &str, target: &str) -> Result<(), io::Error> {
	Command::new("tmux")
		.arg("send-keys")
		.arg("-t")
		.arg(target)
		.arg(command)
		.arg("Enter")
		.status()?;
	Ok(())
}

pub fn get_current_session_property(property: &str) -> Result<String, io::Error> {
	let output = Command::new("tmux")
		.arg("display-message")
		.arg("-p")
		.arg(property)
		.output()?;
	Ok(String::from_utf8(output.stdout).unwrap().trim().into())
}

pub fn get_session_property(property: &str, target: &str) -> Result<String, io::Error> {
	let output = Command::new("tmux")
		.arg("display-message")
		.arg("-p")
		.arg(property)
		.arg("-t")
		.arg(target)
		.output()?;
	Ok(String::from_utf8(output.stdout).unwrap())
}

pub fn get_session_name() -> Result<String, io::Error> {
	get_current_session_property("#{session_name}")
}

pub fn move_window(
	src_session: String,
	window_index: String,
	dest_session: String,
) -> Result<(), io::Error> {
	let src = format!("={src_session}:{window_index}");
	let dest = format!("={dest_session}:");
	Command::new("tmux")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.arg("move-window")
		.arg("-s")
		.arg(src)
		.arg("-t")
		.arg(dest)
		.status()?;
	Ok(())
}

pub fn kill_session_by_session_name(session_name: String) -> Result<bool, io::Error> {
	let exit_status = Command::new("tmux")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.arg("kill-session")
		.arg("-t")
		.arg(format!("={session_name}"))
		.status()?;
	Ok(exit_status.success())
}

pub fn kill_sessions_batch(session_names: &[&str]) -> Result<(), io::Error> {
	if session_names.is_empty() {
		return Ok(());
	}
	let mut cmd = Command::new("tmux");
	cmd.stdout(Stdio::null()).stderr(Stdio::null());
	for (i, name) in session_names.iter().enumerate() {
		if i > 0 {
			cmd.arg(";");
		}
		cmd.arg("kill-session").arg("-t").arg(format!("={name}"));
	}
	cmd.status()?;
	Ok(())
}

pub fn query_sessions_and_windows() -> Result<Option<String>, io::Error> {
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

pub fn kill_current_window() -> Result<bool, io::Error> {
	let exit_status = Command::new("tmux")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.arg("kill-window")
		.status()?;
	Ok(exit_status.success())
}

pub fn has_session(s: String) -> Result<bool, io::Error> {
	let exit_status = Command::new("tmux")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.arg("has-session")
		.arg("-t")
		.arg(format!("={s}"))
		.status()?;
	Ok(exit_status.success())
}
