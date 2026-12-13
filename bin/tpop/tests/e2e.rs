use std::{
	fs,
	io::Write,
	path::{Path, PathBuf},
	process::{Child, Command, Output, Stdio},
	sync::atomic::{AtomicUsize, Ordering},
	thread,
	time::{Duration, Instant},
};

const TPOP_BIN: &str = env!("CARGO_BIN_EXE_tpop");

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Small Python PTY driver that attaches a real 120x40 terminal to an isolated
/// tmux server and forwards anything written to its stdin straight to the PTY.
const PTY_HELPER: &str = r#"
import fcntl, os, pty, select, signal, struct, sys, termios

sock = sys.argv[1]
session = sys.argv[2]
cwd = sys.argv[3]

env = {k: v for k, v in os.environ.items() if not k.startswith("TMUX")}
env["TERM"] = "xterm-256color"

pid, master_fd = pty.fork()
if pid == 0:
    os.execvpe(
        "tmux",
        ["tmux", "-S", sock, "-f", "/dev/null", "new-session", "-s", session, "-c", cwd],
        env,
    )

fcntl.ioctl(master_fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
stdin_fd = sys.stdin.fileno()

def cleanup(_signum, _frame):
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        pass
    sys.exit(0)

signal.signal(signal.SIGTERM, cleanup)
signal.signal(signal.SIGINT, cleanup)

try:
    while True:
        rlist, _, _ = select.select([master_fd, stdin_fd], [], [], 0.2)
        if master_fd in rlist:
            try:
                data = os.read(master_fd, 4096)
                if not data:
                    break
            except OSError:
                break
        if stdin_fd in rlist:
            data = os.read(stdin_fd, 4096)
            if not data:
                break
            os.write(master_fd, data)
        done_pid, _ = os.waitpid(pid, os.WNOHANG)
        if done_pid != 0:
            break
finally:
    try:
        os.close(master_fd)
    except OSError:
        pass
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        pass
    try:
        os.waitpid(pid, 0)
    except OSError:
        pass
"#;

fn prerequisites_available() -> bool {
	let has_tmux = Command::new("tmux")
		.arg("-V")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.map(|s| s.success())
		.unwrap_or(false);
	let has_python = Command::new("python3")
		.arg("--version")
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.map(|s| s.success())
		.unwrap_or(false);
	has_tmux && has_python
}

struct TmuxHarness {
	root: PathBuf,
	sock: PathBuf,
	work_dir: PathBuf,
	pty_child: Child,
	server_pid: String,
}

impl TmuxHarness {
	fn start(test_name: &str) -> Self {
		let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
		let root = std::env::temp_dir().join(format!(
			"tpop-e2e-{}-{}-{}",
			std::process::id(),
			id,
			test_name
		));
		let _ = fs::remove_dir_all(&root);
		let work_dir = root.join("work");
		fs::create_dir_all(&work_dir).expect("create test work dir");
		let sock = root.join("tmux.sock");

		let pty_child = Command::new("python3")
			.args(["-u", "-c", PTY_HELPER])
			.arg(&sock)
			.arg("main")
			.arg(&work_dir)
			.env_remove("TMUX")
			.env_remove("TMUX_PANE")
			.stdin(Stdio::piped())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.spawn()
			.expect("spawn python PTY helper for isolated tmux");

		let mut harness = Self {
			root,
			sock,
			work_dir,
			pty_child,
			server_pid: String::new(),
		};

		// Wait until the isolated tmux server accepts commands and has an attached client.
		harness.wait_until(Duration::from_secs(5), "isolated tmux server ready", |h| {
			let out = h.tmux(&["list-clients", "-F", "#{client_session}"]);
			out.status.success()
				&& String::from_utf8_lossy(&out.stdout)
					.lines()
					.any(|l| l == "main")
		});

		// Use POSIX sh for predictable shell behavior across environments.
		let _ = harness.tmux(&["set-option", "-g", "default-shell", "/bin/sh"]);

		let pid_out = harness.tmux(&["display-message", "-p", "#{pid}"]);
		assert!(pid_out.status.success(), "must query isolated server pid");
		harness.server_pid = String::from_utf8_lossy(&pid_out.stdout).trim().to_owned();
		assert!(!harness.server_pid.is_empty());

		harness
	}

	/// Run `tmux` strictly against the isolated socket, never touching any ambient `$TMUX`.
	fn tmux(&self, args: &[&str]) -> Output {
		Command::new("tmux")
			.arg("-S")
			.arg(&self.sock)
			.args(args)
			.env_remove("TMUX")
			.env_remove("TMUX_PANE")
			.output()
			.expect("run isolated tmux command")
	}

	fn tmux_stdout(&self, args: &[&str]) -> String {
		let out = self.tmux(args);
		assert!(
			out.status.success(),
			"tmux {:?} failed: {}",
			args,
			String::from_utf8_lossy(&out.stderr)
		);
		String::from_utf8_lossy(&out.stdout).into_owned()
	}

	fn tmux_env_for_session(&self, session_num: &str) -> String {
		format!(
			"{},{},{}",
			self.sock.display(),
			self.server_pid,
			session_num
		)
	}

	fn session_and_pane(&self, session_name: &str) -> (String, String) {
		let target = format!("={session_name}:");
		let raw = self.tmux_stdout(&[
			"display-message",
			"-t",
			&target,
			"-p",
			"#{session_id}\t#{pane_id}",
		]);
		let mut parts = raw.trim().split('\t');
		let session_num = parts
			.next()
			.expect("session_id")
			.trim_start_matches('$')
			.to_owned();
		let pane_id = parts.next().expect("pane_id").to_owned();
		(session_num, pane_id)
	}

	fn tpop_cmd(&self, session_name: &str, args: &[&str]) -> Command {
		let (session_num, pane_id) = self.session_and_pane(session_name);
		let mut cmd = Command::new(TPOP_BIN);
		cmd.args(args)
			.env_remove("TMUX")
			.env_remove("TMUX_PANE")
			.env("TMUX", self.tmux_env_for_session(&session_num))
			.env("TMUX_PANE", pane_id)
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		cmd
	}

	fn run_tpop(&self, session_name: &str, args: &[&str]) -> Output {
		self.tpop_cmd(session_name, args)
			.output()
			.expect("run tpop")
	}

	fn spawn_tpop(&self, session_name: &str, args: &[&str]) -> Child {
		self.tpop_cmd(session_name, args)
			.spawn()
			.expect("spawn tpop")
	}

	fn send_pty_bytes(&mut self, bytes: &[u8]) {
		let stdin = self.pty_child.stdin.as_mut().expect("pty stdin piped");
		stdin.write_all(bytes).expect("write to pty");
		stdin.flush().expect("flush pty");
	}

	fn list_clients(&self) -> Vec<String> {
		self.tmux_stdout(&["list-clients", "-F", "#{client_session}"])
			.lines()
			.map(str::to_owned)
			.collect()
	}

	fn list_sessions(&self) -> Vec<String> {
		self.tmux_stdout(&["list-sessions", "-F", "#{session_name}"])
			.lines()
			.map(str::to_owned)
			.collect()
	}

	fn assert_no_tmux_errors(&self) {
		let msgs = self.tmux_stdout(&["show-messages"]);
		assert!(
			!msgs.contains("sessions should be nested with care"),
			"unexpected nested-session error in tmux messages:\n{msgs}"
		);
		assert!(
			!msgs.contains("no such session"),
			"unexpected no-such-session error in tmux messages:\n{msgs}"
		);
	}

	fn wait_until<F>(&self, timeout: Duration, what: &str, mut cond: F)
	where
		F: FnMut(&Self) -> bool,
	{
		let deadline = Instant::now() + timeout;
		while Instant::now() < deadline {
			if cond(self) {
				return;
			}
			thread::sleep(Duration::from_millis(40));
		}
		panic!(
			"timed out waiting for {what}.\nsessions: {:?}\nclients: {:?}\nmessages:\n{}",
			self.tmux(&["list-sessions"]).stdout,
			self.tmux(&["list-clients"]).stdout,
			String::from_utf8_lossy(&self.tmux(&["show-messages"]).stdout),
		);
	}

	fn wait_child_exit(child: &mut Child, timeout: Duration) -> i32 {
		let deadline = Instant::now() + timeout;
		while Instant::now() < deadline {
			if let Some(status) = child.try_wait().expect("poll child") {
				return status.code().unwrap_or(-1);
			}
			thread::sleep(Duration::from_millis(30));
		}
		let _ = child.kill();
		let _ = child.wait();
		panic!("timed out waiting for popup process to exit");
	}

	fn canonical_dir(path: &Path) -> String {
		fs::canonicalize(path)
			.unwrap_or_else(|_| path.to_path_buf())
			.to_string_lossy()
			.into_owned()
	}
}

impl Drop for TmuxHarness {
	fn drop(&mut self) {
		if self.sock.exists() {
			let _ = Command::new("tmux")
				.arg("-S")
				.arg(&self.sock)
				.arg("kill-server")
				.env_remove("TMUX")
				.env_remove("TMUX_PANE")
				.stdout(Stdio::null())
				.stderr(Stdio::null())
				.status();
		}
		let _ = self.pty_child.kill();
		let _ = self.pty_child.wait();
		let _ = fs::remove_dir_all(&self.root);
	}
}

#[test]
fn e2e_toggle_opens_persists_hides_and_reattaches_without_nesting_error() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("toggle_lifecycle");
	let popup_name = "popup-[@0][main]";

	// 1. First toggle creates popup session with metadata and keeps popup open.
	let mut p1 = h.spawn_tpop("main", &["toggle"]);
	h.wait_until(Duration::from_secs(5), "popup client attached", |h| {
		h.list_clients().iter().any(|s| s == popup_name)
	});
	// Confirm the popup stays alive instead of closing immediately.
	thread::sleep(Duration::from_millis(250));
	assert!(
		p1.try_wait().expect("poll p1").is_none(),
		"popup closed prematurely instead of staying attached"
	);

	// Verify session options and parent tracking metadata were actually applied.
	let meta = h.tmux_stdout(&[
		"list-sessions",
		"-F",
		"#{session_name}|#{@tpop_parent_session}|#{@tpop_parent_window}|#{destroy-unattached}",
	]);
	assert!(
		meta.lines().any(|l| l == "popup-[@0][main]|$0|@0|off"),
		"expected popup metadata and destroy-unattached=off, got:\n{meta}"
	);

	// Verify popup inherits parent working directory.
	let popup_path = h
		.tmux_stdout(&[
			"display-message",
			"-t",
			&format!("={popup_name}:"),
			"-p",
			"#{pane_current_path}",
		])
		.trim()
		.to_owned();
	assert_eq!(
		TmuxHarness::canonical_dir(Path::new(&popup_path)),
		TmuxHarness::canonical_dir(&h.work_dir)
	);

	// 2. Toggle from inside popup detaches popup while keeping session alive.
	let hide = h.run_tpop(popup_name, &["toggle"]);
	assert!(hide.status.success(), "toggle hide failed");
	assert_eq!(
		TmuxHarness::wait_child_exit(&mut p1, Duration::from_secs(5)),
		0
	);
	assert!(
		h.list_sessions().iter().any(|s| s == popup_name),
		"popup session should persist after hiding"
	);
	assert!(
		!h.list_clients().iter().any(|s| s == popup_name),
		"popup client should be detached after hiding"
	);

	// 3. Second toggle re-attaches to the existing persistent popup session.
	let mut p2 = h.spawn_tpop("main", &["toggle"]);
	h.wait_until(Duration::from_secs(5), "popup re-attached", |h| {
		h.list_clients().iter().any(|s| s == popup_name)
	});
	thread::sleep(Duration::from_millis(250));
	assert!(
		p2.try_wait().expect("poll p2").is_none(),
		"re-attached popup closed prematurely"
	);

	let hide2 = h.run_tpop(popup_name, &["toggle"]);
	assert!(hide2.status.success());
	assert_eq!(
		TmuxHarness::wait_child_exit(&mut p2, Duration::from_secs(5)),
		0
	);

	h.assert_no_tmux_errors();
}

#[test]
fn e2e_popup_immune_to_shell_glob_collision_in_cwd() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("glob_collision");
	let popup_name = "popup-[@0][main]";

	// A filename matching the unquoted glob `popup-[@0][main]` would break a
	// shell-evaluated `tmux new -A -s popup-[@0][main]` command.
	fs::write(h.work_dir.join("popup-@m"), b"").expect("create glob trap file");

	let mut popup = h.spawn_tpop("main", &["toggle"]);
	h.wait_until(
		Duration::from_secs(5),
		"popup attached despite glob file",
		|h| h.list_clients().iter().any(|s| s == popup_name),
	);
	thread::sleep(Duration::from_millis(200));
	assert!(popup.try_wait().expect("poll popup").is_none());

	let hide = h.run_tpop(popup_name, &["hide"]);
	assert!(hide.status.success());
	assert_eq!(
		TmuxHarness::wait_child_exit(&mut popup, Duration::from_secs(5)),
		0
	);
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_show_and_hide_are_mode_guarded() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("show_hide_guards");
	let popup_name = "popup-[@0][main]";

	// `tpop hide` in normal mode must NOT detach the normal client.
	let noop_hide = h.run_tpop("main", &["hide"]);
	assert!(noop_hide.status.success());
	assert!(h.list_clients().iter().any(|s| s == "main"));

	// `tpop show` opens the popup.
	let mut popup = h.spawn_tpop("main", &["show"]);
	h.wait_until(Duration::from_secs(5), "popup shown", |h| {
		h.list_clients().iter().any(|s| s == popup_name)
	});

	// `tpop show` inside popup mode is a no-op and leaves the popup open.
	let noop_show = h.run_tpop(popup_name, &["show"]);
	assert!(noop_show.status.success());
	assert!(popup.try_wait().expect("poll popup").is_none());

	// `tpop hide` inside popup mode closes the popup.
	let hide = h.run_tpop(popup_name, &["hide"]);
	assert!(hide.status.success());
	assert_eq!(
		TmuxHarness::wait_child_exit(&mut popup, Duration::from_secs(5)),
		0
	);
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_per_window_popups_are_isolated() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("per_window");
	let dir_b = h.root.join("dir_b");
	fs::create_dir_all(&dir_b).expect("create dir_b");

	// Create popup for window @0.
	assert!(h.run_tpop("main", &["create"]).status.success());

	// Open second window @1 in dir_b and create its popup.
	let win1 = h
		.tmux_stdout(&[
			"new-window",
			"-t",
			"=main:",
			"-c",
			dir_b.to_str().unwrap(),
			"-P",
			"-F",
			"#{window_id}",
		])
		.trim()
		.to_owned();
	assert_ne!(win1, "@0");
	let expected_dir_b = TmuxHarness::canonical_dir(&dir_b);
	h.wait_until(
		Duration::from_secs(5),
		"new window cwd settled to dir_b",
		|h| {
			let cwd = h
				.tmux_stdout(&[
					"display-message",
					"-t",
					"=main:",
					"-p",
					"#{pane_current_path}",
				])
				.trim()
				.to_owned();
			TmuxHarness::canonical_dir(Path::new(&cwd)) == expected_dir_b
		},
	);
	assert!(h.run_tpop("main", &["create"]).status.success());

	let popup_0 = "popup-[@0][main]";
	let popup_1 = format!("popup-[{win1}][main]");
	let sessions = h.list_sessions();
	assert!(sessions.iter().any(|s| s == popup_0));
	assert!(sessions.iter().any(|s| s == &popup_1));

	h.wait_until(
		Duration::from_secs(5),
		"popup_1 cwd settled to dir_b",
		|h| {
			let path_1 = h
				.tmux_stdout(&[
					"display-message",
					"-t",
					&format!("={popup_1}:"),
					"-p",
					"#{pane_current_path}",
				])
				.trim()
				.to_owned();
			TmuxHarness::canonical_dir(Path::new(&path_1)) == expected_dir_b
		},
	);
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_run_silent_creates_named_window_in_popup_session() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("run_silent");
	let popup_name = "popup-[@0][main]";

	let out = h.run_tpop("main", &["run", "--silent", "echo TPOP_E2E_OK", "runner"]);
	assert!(
		out.status.success(),
		"tpop run --silent failed: {}",
		String::from_utf8_lossy(&out.stderr)
	);

	let windows = h.tmux_stdout(&[
		"list-windows",
		"-t",
		&format!("={popup_name}:"),
		"-F",
		"#{window_name}",
	]);
	assert!(
		windows.lines().any(|w| w == "runner"),
		"expected 'runner' window in {popup_name}, got:\n{windows}"
	);

	h.wait_until(
		Duration::from_secs(5),
		"command output in runner pane",
		|h| {
			let pane =
				h.tmux_stdout(&["capture-pane", "-p", "-t", &format!("={popup_name}:runner")]);
			pane.contains("TPOP_E2E_OK")
		},
	);
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_digest_moves_window_into_popup_and_replaces_it() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("digest");
	let popup_name = "popup-[@0][main]";

	// Give the original window a recognizable name.
	let _ = h.tmux_stdout(&["rename-window", "-t", "=main:0", "digested_win"]);

	let out = h.run_tpop("main", &["digest"]);
	assert!(
		out.status.success(),
		"tpop digest failed: {}",
		String::from_utf8_lossy(&out.stderr)
	);

	let popup_windows = h.tmux_stdout(&[
		"list-windows",
		"-t",
		&format!("={popup_name}:"),
		"-F",
		"#{window_name}",
	]);
	assert!(
		popup_windows.lines().any(|w| w == "digested_win"),
		"expected 'digested_win' moved to {popup_name}, got:\n{popup_windows}"
	);

	// Main session must still have its replacement window.
	let main_windows = h.tmux_stdout(&["list-windows", "-t", "=main:", "-F", "#{window_id}"]);
	assert_eq!(main_windows.lines().count(), 1);
	assert_ne!(main_windows.trim(), "@0");
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_kill_window_removes_matching_popup_session() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("kill_window");

	// Create second window and its popup.
	let win1 = h
		.tmux_stdout(&["new-window", "-t", "=main:", "-P", "-F", "#{window_id}"])
		.trim()
		.to_owned();
	let popup_1 = format!("popup-[{win1}][main]");
	assert!(h.run_tpop("main", &["create"]).status.success());
	assert!(h.list_sessions().iter().any(|s| s == &popup_1));

	// Kill active window (@1) and its popup via `tpop kill-window`.
	let out = h.run_tpop("main", &["kill-window"]);
	assert!(out.status.success());

	let sessions = h.list_sessions();
	assert!(
		!sessions.iter().any(|s| s == &popup_1),
		"{popup_1} should be killed by kill-window, remaining: {sessions:?}"
	);
	let windows = h.tmux_stdout(&["list-windows", "-t", "=main:", "-F", "#{window_id}"]);
	assert_eq!(windows.trim(), "@0");
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_gc_cleans_orphaned_popups_and_keeps_live_ones() {
	if !prerequisites_available() {
		return;
	}
	let h = TmuxHarness::start("gc");

	// Create popup for live window @0.
	assert!(h.run_tpop("main", &["create"]).status.success());

	// Create second window @1 and its popup, then kill @1 directly (orphaning its popup).
	let win1 = h
		.tmux_stdout(&["new-window", "-t", "=main:", "-P", "-F", "#{window_id}"])
		.trim()
		.to_owned();
	let orphan_meta = format!("popup-[{win1}][main]");
	assert!(h.run_tpop("main", &["create"]).status.success());
	let _ = h.tmux_stdout(&["kill-window", "-t", &format!("=main:{win1}")]);

	// Also create a legacy-named orphan popup and an unrelated normal session.
	let _ = h.tmux_stdout(&["new-session", "-d", "-s", "popup-[@999][ghost]"]);
	let _ = h.tmux_stdout(&["new-session", "-d", "-s", "other"]);

	let out = h.run_tpop("main", &["gc"]);
	assert!(
		out.status.success(),
		"tpop gc failed: {}",
		String::from_utf8_lossy(&out.stderr)
	);

	let sessions = h.list_sessions();
	assert!(sessions.iter().any(|s| s == "main"));
	assert!(sessions.iter().any(|s| s == "other"));
	assert!(sessions.iter().any(|s| s == "popup-[@0][main]"));
	assert!(!sessions.iter().any(|s| s == &orphan_meta));
	assert!(!sessions.iter().any(|s| s == "popup-[@999][ghost]"));
	h.assert_no_tmux_errors();
}

#[test]
fn e2e_ctrl_backslash_keybind_toggles_popup_open_and_closed() {
	if !prerequisites_available() {
		return;
	}
	let mut h = TmuxHarness::start("keybind_toggle");
	let popup_name = "popup-[@0][main]";

	// Mirror ~/.config/tmux/tmux.conf binding against the freshly built tpop binary.
	let run_cmd = format!("{TPOP_BIN} toggle");
	let _ = h.tmux_stdout(&["bind-key", "-n", r"C-\", "run-shell", &run_cmd]);

	// Press Ctrl+\ (ASCII FS, 0x1c) to open popup.
	h.send_pty_bytes(&[0x1c]);
	h.wait_until(Duration::from_secs(5), "popup opened via Ctrl+\\", |h| {
		h.list_clients().iter().any(|s| s == popup_name)
	});
	thread::sleep(Duration::from_millis(250));
	assert!(
		h.list_clients().iter().any(|s| s == popup_name),
		"popup closed immediately after opening via Ctrl+\\"
	);

	// Press Ctrl+\ again inside the popup to hide it.
	h.send_pty_bytes(&[0x1c]);
	h.wait_until(Duration::from_secs(5), "popup hidden via Ctrl+\\", |h| {
		!h.list_clients().iter().any(|s| s == popup_name)
	});
	assert!(
		h.list_sessions().iter().any(|s| s == popup_name),
		"popup session should still exist after hiding via Ctrl+\\"
	);

	// Press Ctrl+\ a third time to verify re-attaching via keybind works too.
	h.send_pty_bytes(&[0x1c]);
	h.wait_until(Duration::from_secs(5), "popup re-opened via Ctrl+\\", |h| {
		h.list_clients().iter().any(|s| s == popup_name)
	});
	h.send_pty_bytes(&[0x1c]);
	h.wait_until(
		Duration::from_secs(5),
		"popup hidden again via Ctrl+\\",
		|h| !h.list_clients().iter().any(|s| s == popup_name),
	);

	h.assert_no_tmux_errors();
}
