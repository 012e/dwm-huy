import Lake
open System Lake DSL

package dwm where
  moreLinkArgs := #[
    "/usr/lib/x86_64-linux-gnu/libX11.so",
    "/usr/lib/x86_64-linux-gnu/libXinerama.so",
    "/usr/lib/x86_64-linux-gnu/libXft.so",
    "/usr/lib/x86_64-linux-gnu/libfontconfig.so",
    "/usr/lib/x86_64-linux-gnu/libfreetype.so",
    "-Wl,--rpath-link=/usr/lib/x86_64-linux-gnu"
  ]

extern_lib x11_shim pkg := do
  let oFile := pkg.buildDir / "shim" / "x11_shim.o"
  let srcJob ← inputTextFile (pkg.dir / "shim" / "x11_shim.c")
  let weakArgs := #[
    "-I", (← getLeanIncludeDir).toString,
    "-I/usr/include/freetype2",
    "-I/usr/X11R6/include"
  ]
  let traceArgs := #[
    "-DXINERAMA",
    "-D_DEFAULT_SOURCE",
    "-D_XOPEN_SOURCE=700L",
    "-O2",
    "-fPIC",
    "-Wall",
    "-Wno-deprecated-declarations"
  ]
  let oJob ← buildO oFile srcJob weakArgs traceArgs "cc"
  let libFile := pkg.staticLibDir / nameToStaticLib "x11_shim"
  buildStaticLib libFile #[oJob]

lean_lib X11

lean_lib Dwm

@[default_target]
lean_exe dwm where
  root := `Main

lean_exe transient where
  root := `Transient

@[test_driver]
lean_exe «dwm-test» where
  root := `Test

private def runPyScript (relPath : String) (args : List String) : ScriptM ExitCode := do
  let scriptPath := (← getWorkspace).root.dir / relPath
  let cleanArgs := args.filter (· != "--")
  let child ← IO.Process.spawn {
    cmd := "python3"
    args := #[scriptPath.toString] ++ cleanArgs.toArray
    stdin := .inherit
    stdout := .inherit
    stderr := .inherit
  }
  child.wait

/-- Build and install `dwm`, man page, and autostart symlink (`lake run install [-- --prefix ...]`). -/
script install (args) :=
  runPyScript "scripts/install.py" args

/-- Uninstall `dwm`, man page, and autostart symlink (`lake run uninstall`). -/
script uninstall (args) :=
  runPyScript "scripts/install.py" ("--uninstall" :: args)

/-- Run automated headless X11 end-to-end integration tests (`lake run e2e`). -/
script e2e (args) :=
  runPyScript "scripts/e2e.py" args

/-- Spawn an interactive nested `dwm` session in Xephyr (`lake run spawn [-- --screen 1280x720]`). -/
script spawn (args) :=
  runPyScript "scripts/spawn.py" args
