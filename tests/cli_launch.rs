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
                "return { match = { vendor = 0x231d, product = 0x0200 }, grab = true }",
            ),
            (
                "orion2",
                "return { match = { vendor = 0x4098, product = 0xbe62 }, grab = true }",
            ),
            (
                "passive_kb",
                "return { match = { vendor = 0xbeeb, product = 0x0002 }, grab = false }",
            ),
        ],
        &[(
            "sim",
            r#"
            return {
              devices = {
                orion2 = { grab = false },
              },
              mappings = {
                vkb        = { BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")) },
                orion2     = { BTN_TRIGGER = btn_to_btn(key("KEY_E")) },
                passive_kb = { KEY_F1      = btn_to_btn(key("KEY_F2")) },
              },
            }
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
    fs::write(
        dev_dir.join("stick.lua"),
        "return { match = { name = 'NoSuchHW' } }",
    )
    .unwrap();
    fs::write(
        prof_dir.join("mw5.lua"),
        r#"
        return {
          steam_app_id = 784080,
          virtual_devices = {},
          mappings = {
            stick = {
              BTN_THUMB2 = todo("Override Shutdown", { note = "assign later" }),
            },
          },
          unmapped = {
            todo("Coolant Flush", { out = key("KEY_C") }),
          },
        }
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
