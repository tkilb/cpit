//! Integration tests for CLI subcommands (`cpit launch`, `cpit status`,
//! `cpit todo`, `cpit profile`, `cpit stop`), Steam `AppId` resolution,
//! daemon auto-start, revert-on-exit, and `--no-revert`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use cpit::cli::launch::{build_sdl_ignore_devices, resolve_steam_app_id};
use cpit::config::ConfigSet;

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn resolves_steam_app_id_from_args_and_env() {
    let args = vec![
        "/usr/bin/env".into(),
        "AppId=784080".into(),
        "game.exe".into(),
    ];
    // Arg takes precedence over env var.
    assert_eq!(resolve_steam_app_id(&args, Some("999999")), Some(784080));

    // Falls back to SteamAppId env var when not in args.
    let plain_args = vec!["game.exe".into()];
    assert_eq!(
        resolve_steam_app_id(&plain_args, Some("2000890")),
        Some(2000890)
    );

    // Returns None when neither is valid.
    assert_eq!(resolve_steam_app_id(&plain_args, None), None);
    assert_eq!(resolve_steam_app_id(&plain_args, Some("not_a_num")), None);
}

#[test]
fn builds_sdl_ignore_devices_for_grabbed_devices_and_preserves_existing() {
    let cfg = ConfigSet::load_from_sources(
        &[
            (
                "vkb",
                "match: { vendor: 0x231d, product: 0x0200 }\ngrab: true\n",
            ),
            (
                "orion2",
                "match: { vendor: 0x4098, product: 0xbe62 }\ngrab: true\n",
            ),
            (
                "passive_kb",
                "match: { vendor: 0xbeeb, product: 0x0002 }\ngrab: false\n",
            ),
        ],
        &[(
            "sim",
            r#"
virtual_devices:
  keyboard: true
devices:
  orion2: { grab: false }
maps:
  - { from: vkb.BTN_TRIGGER, to: key:KEY_SPACE }
  - { from: orion2.BTN_TRIGGER, to: key:KEY_E }
  - { from: passive_kb.KEY_F1, to: key:KEY_F2 }
"#,
        )],
    )
    .unwrap();
    let prof = cfg.profile("sim").unwrap();

    // Only `vkb` has effective grab = true (`orion2` overridden false, `passive_kb` false).
    assert_eq!(
        build_sdl_ignore_devices(&cfg, prof, None),
        Some("0x231d/0x0200".into())
    );
    // Preserves pre-existing entries without duplicating.
    assert_eq!(
        build_sdl_ignore_devices(&cfg, prof, Some("0x1111/0x2222,0x231d/0x0200")),
        Some("0x1111/0x2222,0x231d/0x0200".into())
    );
}

#[test]
fn cli_launch_autostarts_daemon_reverts_on_exit_and_supports_no_revert_and_todo() {
    let bin = env!("CARGO_BIN_EXE_cpit");
    let root = unique_temp_dir("cpit_cli_launch");
    let cfg_dir = root.join("config");
    let dev_dir = cfg_dir.join("devices");
    let prof_dir = cfg_dir.join("profiles");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::create_dir_all(&prof_dir).unwrap();

    // Zero virtual_devices enabled so this test runs cleanly even without /dev/uinput access.
    fs::write(dev_dir.join("stick.yaml"), "match:\n  name: NoSuchHW\n").unwrap();
    fs::write(
        prof_dir.join("mw5.yaml"),
        r#"
steam_app_id: 784080
virtual_devices: {}
maps:
  - name: Override Shutdown
    note: assign later
    from: stick.BTN_THUMB2
  - name: Coolant Flush
    to: key:KEY_C
"#,
    )
    .unwrap();

    let sock = root.join("cpit.sock");
    let lock = root.join("cpit.lock");

    // 1. `cpit todo` lists both inline and inventory placeholders.
    let todo_out = Command::new(bin)
        .args(["--config-dir", cfg_dir.to_str().unwrap(), "todo"])
        .output()
        .unwrap();
    assert!(todo_out.status.success());
    let todo_stdout = String::from_utf8_lossy(&todo_out.stdout);
    assert!(todo_stdout.contains("Override Shutdown"));
    assert!(todo_stdout.contains("Coolant Flush"));
    assert!(todo_stdout.contains("stick.BTN_THUMB2"));

    // 2. `cpit launch` auto-starts daemon, activates `mw5` during command, and reverts to `idle`.
    let check_cmd = format!(
        "{bin} --config-dir {} --socket {} --lock {} status",
        cfg_dir.display(),
        sock.display(),
        lock.display()
    );
    let launch_out = Command::new(bin)
        .env("SteamAppId", "784080")
        .args([
            "--config-dir",
            cfg_dir.to_str().unwrap(),
            "--socket",
            sock.to_str().unwrap(),
            "--lock",
            lock.to_str().unwrap(),
            "launch",
            "--",
            "/bin/sh",
            "-c",
            &check_cmd,
        ])
        .output()
        .unwrap();
    assert!(
        launch_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&launch_out.stderr)
    );
    let launch_stdout = String::from_utf8_lossy(&launch_out.stdout);
    assert!(launch_stdout.contains("Profile: mw5"));
    assert!(launch_stdout.contains("Override Shutdown"));

    // After launch exits, daemon should have reverted to `idle`.
    let status_after = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(status_after.status.success());
    assert!(String::from_utf8_lossy(&status_after.stdout).contains("Profile: idle"));

    // 3. `cpit launch --no-revert` with `AppId=784080` keeps `mw5` active after exit.
    let no_revert = Command::new(bin)
        .args([
            "--config-dir",
            cfg_dir.to_str().unwrap(),
            "--socket",
            sock.to_str().unwrap(),
            "--lock",
            lock.to_str().unwrap(),
            "launch",
            "--no-revert",
            "--",
            "/bin/sh",
            "-c",
            "true",
            "AppId=784080",
        ])
        .output()
        .unwrap();
    assert!(no_revert.status.success());

    let status_kept = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "status"])
        .output()
        .unwrap();
    assert!(status_kept.status.success());
    assert!(String::from_utf8_lossy(&status_kept.stdout).contains("Profile: mw5"));

    // 4. `cpit check` validates all configs (and `cpit check mw5` validates a single profile).
    let check_all = Command::new(bin)
        .args(["--config-dir", cfg_dir.to_str().unwrap(), "check"])
        .output()
        .unwrap();
    assert!(check_all.status.success());
    assert!(String::from_utf8_lossy(&check_all.stdout).contains("OK: 1 device(s), 1 profile(s)"));

    let check_missing = Command::new(bin)
        .args([
            "--config-dir",
            cfg_dir.to_str().unwrap(),
            "check",
            "does_not_exist",
        ])
        .output()
        .unwrap();
    assert!(!check_missing.status.success());

    // 5. `cpit stop` cleanly shuts down the daemon.
    let stop_out = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "stop"])
        .output()
        .unwrap();
    assert!(stop_out.status.success());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_launch_spawns_and_cleans_up_profile_companions() {
    // Empty companion command array must fail validation.
    let bad = ConfigSet::load_from_sources(&[], &[("bad", "companions:\n  - []\nmaps: []\n")]);
    assert!(bad.is_err());

    let root = unique_temp_dir("cpit_cli_companions");
    let cfg_dir = root.join("config");
    let sock = root.join("cpit.sock");
    let lock = root.join("cpit.lock");
    let marker = root.join("companion_started.txt");
    let pid_file = root.join("companion.pid");
    fs::create_dir_all(cfg_dir.join("devices")).unwrap();
    fs::create_dir_all(cfg_dir.join("profiles")).unwrap();

    // Companion writes its PID + $CPIT_SOCKET to marker and sleeps until terminated.
    let comp_script = format!(
        "echo \"$$:$CPIT_SOCKET\" > '{}'; echo $$ > '{}'; exec sleep 30",
        marker.display(),
        pid_file.display()
    );
    fs::write(
        cfg_dir.join("profiles/sim.yaml"),
        format!(
            "steam_app_id: 2168680\nvirtual_devices: {{}}\ncompanions:\n  - [/bin/sh, -c, \"{}\"]\nmaps: []\n",
            comp_script.replace('"', "\\\"")
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_cpit");
    let launch_out = Command::new(bin)
        .args([
            "--config-dir",
            cfg_dir.to_str().unwrap(),
            "--socket",
            sock.to_str().unwrap(),
            "--lock",
            lock.to_str().unwrap(),
            "launch",
            "--",
            "/bin/sh",
            "-c",
            // Wait briefly for companion to write marker, then exit cleanly.
            &format!(
                "i=0; while [ ! -f '{}' ] && [ $i -lt 50 ]; do sleep 0.02; i=$((i+1)); done",
                marker.display()
            ),
            "AppId=2168680",
        ])
        .output()
        .unwrap();
    assert!(
        launch_out.status.success(),
        "cpit launch failed: {}",
        String::from_utf8_lossy(&launch_out.stderr)
    );

    let marker_contents = fs::read_to_string(&marker).expect("companion should have started");
    assert!(
        marker_contents.contains(sock.to_str().unwrap()),
        "companion should receive CPIT_SOCKET env var, got: {marker_contents}"
    );

    // Verify companion PID is no longer alive after `cpit launch` exited.
    let comp_pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let proc_path = format!("/proc/{comp_pid}");
    assert!(
        !std::path::Path::new(&proc_path).exists(),
        "companion process {comp_pid} should have been terminated on game exit"
    );

    let _ = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "stop"])
        .output();
    let _ = fs::remove_dir_all(&root);
}
