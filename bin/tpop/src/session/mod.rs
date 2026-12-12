pub mod state;
use std::{
	collections::HashSet,
	io::{stdin, Read, Write},
	process::Command,
};

use color_eyre::eyre::{eyre, Result};

use crate::tmux::{
	self,
	commands::{
		kill_current_window, kill_session_by_session_name, kill_sessions_batch,
		query_sessions_and_windows,
	},
	popup::{open_popup, PopupConfig},
};

pub struct NewCommandPaneConfig {
	pub command: String,
	pub path: String,
	pub silent: bool,
	pub name: Option<String>,
}

// TODO: actually implement errors
#[derive(thiserror::Error, Debug)]
pub enum PopupEror {
	#[error("Popup already exists")]
	AlreadyExists,
	#[error("Popup does not exist")]
	DoesNotExist,
	#[error("Currently in normal mode, can't hide anything")]
	CantHideNormalMode,
	#[error("Currently in popup mode, can't show anything")]
	CantShowPopup,
}

pub struct Session {
	pub state: state::State,
	pub name: String,
	pub session_id: String,
	pub current_path: String,
	pub current_window_id: String,
}

const POPUP_PREFIX: &str = "popup-";

fn extract_session_state(session_name: &str) -> state::State {
	if session_name.starts_with(POPUP_PREFIX) {
		state::State::Popup
	} else {
		state::State::Normal
	}
}

fn format_session_name(session_name: &str, current_window_id: &str) -> String {
	format!("{}[{}][{}]", POPUP_PREFIX, current_window_id, session_name)
}

fn tmux_socket_from_env(tmux_env: &str) -> Option<&str> {
	let socket = tmux_env.split(',').next()?;
	if socket.is_empty() {
		None
	} else {
		Some(socket)
	}
}

fn build_popup_attach_command(session_name: &str, tmux_env: Option<&str>) -> Vec<String> {
	let mut args = vec![
		"env".to_owned(),
		"-u".to_owned(),
		"TMUX".to_owned(),
		"-u".to_owned(),
		"TMUX_PANE".to_owned(),
		"tmux".to_owned(),
	];
	if let Some(socket) = tmux_env.and_then(tmux_socket_from_env) {
		args.push("-S".to_owned());
		args.push(socket.to_owned());
	}
	args.extend([
		"new-session".to_owned(),
		"-A".to_owned(),
		"-s".to_owned(),
		session_name.to_owned(),
	]);
	args
}

fn parse_legacy_popup_name(name: &str) -> Option<(&str, &str)> {
	let rest = name.strip_prefix("popup-[")?;
	let (win_id, rest) = rest.split_once("][")?;
	let parent_name = rest.strip_suffix(']')?;
	if win_id.is_empty() || parent_name.is_empty() {
		return None;
	}
	Some((win_id, parent_name))
}

/// Pure orphan detector operating on the combined `list-sessions \; list-windows` output.
pub fn find_orphan_popups(dump: &str) -> Vec<&str> {
	let mut live_session_names: HashSet<&str> = HashSet::new();
	let mut live_session_ids: HashSet<&str> = HashSet::new();
	let mut popups: Vec<(&str, &str, &str)> = Vec::new();
	let mut all_windows: Vec<(&str, &str)> = Vec::new();

	for line in dump.lines() {
		let mut parts = line.split('\t');
		match parts.next() {
			Some("S") => {
				let Some(name) = parts.next() else {
					continue;
				};
				let Some(sid) = parts.next() else {
					continue;
				};
				let parent_sid = parts.next().unwrap_or("");
				let parent_wid = parts.next().unwrap_or("");
				let is_popup = name.starts_with(POPUP_PREFIX)
					|| !parent_sid.is_empty()
					|| !parent_wid.is_empty();
				if is_popup {
					popups.push((name, parent_sid, parent_wid));
				} else {
					live_session_names.insert(name);
					live_session_ids.insert(sid);
				}
			}
			Some("W") => {
				if let (Some(sid), Some(wid)) = (parts.next(), parts.next()) {
					all_windows.push((sid, wid));
				}
			}
			_ => {}
		}
	}

	if popups.is_empty() {
		return Vec::new();
	}

	let live_windows: HashSet<&str> = all_windows
		.into_iter()
		.filter(|(sid, _)| live_session_ids.contains(sid))
		.map(|(_, wid)| wid)
		.collect();

	let mut orphans = Vec::new();
	for (name, parent_sid, parent_wid) in popups {
		let is_orphan = if !parent_sid.is_empty() || !parent_wid.is_empty() {
			(!parent_sid.is_empty() && !live_session_ids.contains(parent_sid))
				|| (!parent_wid.is_empty() && !live_windows.contains(parent_wid))
		} else if let Some((win_id, parent_name)) = parse_legacy_popup_name(name) {
			!live_session_names.contains(parent_name) || !live_windows.contains(win_id)
		} else {
			false
		};
		if is_orphan {
			orphans.push(name);
		}
	}
	orphans
}

/// Garbage-collect all orphaned popup sessions in at most 2 tmux IPC round-trips
/// (1 when nothing is orphaned).
pub fn gc_orphan_popups() -> Result<usize> {
	let Some(dump) = query_sessions_and_windows()? else {
		return Ok(0);
	};
	let orphans = find_orphan_popups(&dump);
	let count = orphans.len();
	if count > 0 {
		kill_sessions_batch(&orphans)?;
	}
	Ok(count)
}

impl Session {
	pub fn current() -> Result<Self> {
		let raw = tmux::commands::get_current_session_property(
			"#{session_name}\t#{session_id}\t#{window_id}\t#{pane_current_path}",
		)?;
		let mut parts = raw.splitn(4, '\t');
		let name = parts
			.next()
			.ok_or_else(|| eyre!("missing session_name"))?
			.to_owned();
		let session_id = parts
			.next()
			.ok_or_else(|| eyre!("missing session_id"))?
			.to_owned();
		let current_window_id = parts
			.next()
			.ok_or_else(|| eyre!("missing window_id"))?
			.to_owned();
		let current_path = parts
			.next()
			.ok_or_else(|| eyre!("missing pane_current_path"))?
			.to_owned();
		let state = extract_session_state(&name);
		Ok(Self {
			state,
			name,
			session_id,
			current_path,
			current_window_id,
		})
	}

	fn get_popup_session_name(&self) -> String {
		if self.name.starts_with(POPUP_PREFIX) {
			self.name.clone()
		} else {
			format_session_name(&self.name, &self.current_window_id)
		}
	}

	fn get_parent_session_name(&self) -> String {
		if !self.name.starts_with(POPUP_PREFIX) {
			self.name.clone()
		} else {
			format!(
				"{}[{}][{}]",
				POPUP_PREFIX, self.current_window_id, self.name
			)
		}
	}

	fn kill_popups(&self) -> Result<()> {
		assert!(self.state == state::State::Normal);
		kill_session_by_session_name(self.get_popup_session_name())?;
		Ok(())
	}

	pub fn kill_current_window_and_popups(&self) -> Result<()> {
		match self.state {
			state::State::Normal => {
				self.kill_popups()?;
				kill_current_window()?;
			}
			state::State::Popup => {
				kill_current_window()?;
			}
		};
		Ok(())
	}

	pub fn toggle_popup(&self) -> Result<()> {
		match self.state {
			state::State::Normal => self.show_popup()?,
			state::State::Popup => self.hide_popup()?,
		}
		Ok(())
	}

	pub fn hide_popup(&self) -> Result<()> {
		if self.state == state::State::Popup {
			Command::new("tmux").arg("detach").status()?;
		}
		Ok(())
	}

	pub fn show_popup(&self) -> Result<()> {
		if let state::State::Normal = self.state {
			self.ensure_popup_session_exist()?;
			let tmux_env = std::env::var("TMUX").ok();
			open_popup(PopupConfig {
				// Unset TMUX/TMUX_PANE so nested tmux attach inside display-popup
				// never fails with "sessions should be nested with care", and pass
				// direct argv to avoid shell globbing on `[...]` in session names.
				command: Some(build_popup_attach_command(
					&self.get_popup_session_name(),
					tmux_env.as_deref(),
				)),
				path: self.current_path.clone(),
				height: Some(80),
				width: Some(80),
			})?;
		}
		Ok(())
	}

	pub fn add_popup_pane(&self) -> Result<()> {
		Ok(())
	}

	pub fn spawn_command_window(
		&self,
		NewCommandPaneConfig {
			command,
			path: _,
			silent,
			name,
		}: NewCommandPaneConfig,
	) -> Result<()> {
		self.ensure_popup_session_exist()?;
		let exact_session_target = format!("={}:", self.get_popup_session_name());
		let mut cmd = Command::new("tmux");
		cmd.arg("new-window")
			.arg("-t")
			.arg(&exact_session_target)
			.arg("-n")
			.arg(name.unwrap_or("cmdRunner".to_owned()))
			.arg(command)
			.status()?;

		if !silent {
			Command::new("tmux")
				.arg("set-hook")
				.arg("-t")
				.arg(&exact_session_target)
				.arg("pane-exited")
				.arg("detach")
				.status()?;
			self.show_popup()?;
		}

		Ok(())
	}

	fn pause(&self) {
		let mut stdout = std::io::stdout();
		let _ = stdout.write(b"Press Enter to continue...");
		let _ = stdout.flush();
		let _ = stdin().read(&mut [0]);
	}

	/// Creates new tmux popup session without displaying it (detached).
	/// Popup sessions is defined as a session that starts with "popup" prefix.
	/// The path of the popup session is the same as the current session.
	pub fn ensure_popup_session_exist(&self) -> Result<()> {
		// TODO: check for duplication
		let popup_session_name = self.get_popup_session_name();
		if tmux::commands::has_session(popup_session_name.clone())? {
			return Ok(());
		}
		let exact_target = format!("={popup_session_name}:");
		Command::new("tmux")
			.args([
				"new-session",
				"-d",
				"-s",
				&popup_session_name,
				"-c",
				&self.current_path,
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
				&self.session_id,
				";",
				"set-option",
				"-t",
				&exact_target,
				"@tpop_parent_window",
				&self.current_window_id,
			])
			.status()?;
		Ok(())
	}

	pub fn convert_pane_to_popup(&self) -> Result<()> {
		if self.state == state::State::Popup {
			return Ok(());
		}

		let current_window_index = tmux::commands::get_current_session_property("#{window_index}")?;

		// Create new window to replace the old one.
		Command::new("tmux")
			.arg("new-window")
			.arg("-c")
			.arg(self.current_path.clone())
			.status()
			.expect("must be able to create new window");

		// Ensure that popup session must exists so that we can move current window there
		self.ensure_popup_session_exist()?;

		tmux::commands::move_window(
			self.name.clone(),
			current_window_index,
			self.get_popup_session_name(),
		)?;

		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_orphans_by_metadata_and_legacy_names() {
		let dump = "\
S\tfloaty\t$0\t\t
S\t12345\t$1\t\t
S\tpopup-[@1][12345]\t$2\t$1\t@1
S\tpopup-[@2][12345]\t$3\t$1\t@2
S\tpopup-[@9][dead]\t$4\t$99\t@9
S\tpopup-[@1][renamed_parent]\t$5\t$1\t@1
S\tpopup-[@5][legacy_dead]\t$6\t\t
S\tpopup-[@1][12345]\t$7\t\t
W\t$0\t@0
W\t$1\t@1
W\t$2\t@10
W\t$3\t@11
";
		let orphans = find_orphan_popups(dump);
		assert_eq!(
			orphans,
			vec![
				"popup-[@2][12345]",
				"popup-[@9][dead]",
				"popup-[@5][legacy_dead]",
			]
		);
	}

	#[test]
	fn keeps_unrelated_sessions_untouched() {
		let dump = "\
S\tfloaty\t$0\t\t
S\twork\t$1\t\t
W\t$0\t@0
W\t$1\t@1
";
		assert!(find_orphan_popups(dump).is_empty());
	}

	#[test]
	fn builds_popup_attach_command_unsetting_tmux_and_preserving_socket() {
		assert_eq!(
			build_popup_attach_command(
				"popup-[@2][157878]",
				Some("/tmp/tmux-1000/default,157661,1"),
			),
			vec![
				"env",
				"-u",
				"TMUX",
				"-u",
				"TMUX_PANE",
				"tmux",
				"-S",
				"/tmp/tmux-1000/default",
				"new-session",
				"-A",
				"-s",
				"popup-[@2][157878]",
			]
		);
		assert_eq!(
			build_popup_attach_command("popup-[@2][157878]", None),
			vec![
				"env",
				"-u",
				"TMUX",
				"-u",
				"TMUX_PANE",
				"tmux",
				"new-session",
				"-A",
				"-s",
				"popup-[@2][157878]",
			]
		);
		assert_eq!(
			build_popup_attach_command("popup-[@2][157878]", Some("")),
			vec![
				"env",
				"-u",
				"TMUX",
				"-u",
				"TMUX_PANE",
				"tmux",
				"new-session",
				"-A",
				"-s",
				"popup-[@2][157878]",
			]
		);
	}
}
