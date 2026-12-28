use std::{fs, process::Command};
use tempfile::TempDir;

#[test]
fn commands_track_changes_without_changing_file_contents() {
    let directory = TempDir::new().unwrap();
    let local = directory.path().join("local");
    let remote = directory.path().join("remote");
    fs::create_dir(&local).unwrap();
    fs::create_dir(&remote).unwrap();
    fs::write(local.join("file.txt"), b"local version").unwrap();
    fs::write(remote.join("file.txt"), b"remote version").unwrap();
    let run = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_twintree"))
            .current_dir(directory.path())
            .args(arguments)
            .output()
            .unwrap()
    };
    assert!(
        run(&["init", "--local", "local", "--remote-dir", "remote"])
            .status
            .success()
    );
    assert!(run(&["scan"]).status.success());
    let status = run(&["status"]);
    assert!(
        String::from_utf8(status.stdout)
            .unwrap()
            .contains("local added file.txt")
    );
    let plan = run(&["plan"]);
    assert!(plan.status.success());
    assert!(
        String::from_utf8(plan.stdout)
            .unwrap()
            .contains("ReportConflict")
    );
    let plan = run(&["plan", "--json"]);
    assert!(plan.status.success());
    let value: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(value["executable"], false);
    assert_eq!(value["nodes"][0]["operation"]["kind"], "report_conflict");
    assert!(value["nodes"][0]["expected_local"].is_object());
    assert!(value["nodes"][0]["expected_remote"].is_object());
    let saved = run(&["save-plan"]);
    assert!(saved.status.success());
    assert!(
        String::from_utf8(saved.stdout)
            .unwrap()
            .contains("Saved plan 1")
    );
    let saved = run(&["show-plan", "1"]);
    assert!(saved.status.success());
    let saved: serde_json::Value = serde_json::from_slice(&saved.stdout).unwrap();
    assert_eq!(saved["plan_id"], 1);
    assert_eq!(saved["nodes"], value["nodes"]);
    assert!(run(&["validate-plan", "1"]).status.success());
    fs::write(remote.join("extra.txt"), b"changed after planning").unwrap();
    assert!(!run(&["validate-plan", "1"]).status.success());
    assert!(!run(&["show-plan", "999"]).status.success());
    assert_eq!(fs::read(local.join("file.txt")).unwrap(), b"local version");
    assert_eq!(
        fs::read(remote.join("file.txt")).unwrap(),
        b"remote version"
    );
    fs::remove_dir_all(&remote).unwrap();
    assert!(!run(&["scan"]).status.success());
    assert!(
        String::from_utf8(run(&["status"]).stdout)
            .unwrap()
            .contains("remote added file.txt")
    );
}

#[test]
fn missing_database_is_an_error_without_creating_state() {
    let directory = TempDir::new().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_twintree"))
        .current_dir(directory.path())
        .arg("status")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(!directory.path().join(".twintree").exists());
}

#[cfg(unix)]
#[test]
fn explicit_execution_publishes_once_and_advances_baseline() {
    for source in ["local/file", "remote/file"] {
        let destination = if source == "local/file" {
            "remote"
        } else {
            "local"
        };
        let directory = TempDir::new().unwrap();
        fs::create_dir(directory.path().join("local")).unwrap();
        fs::create_dir(directory.path().join("remote")).unwrap();
        fs::write(directory.path().join(source), b"original").unwrap();
        let run = |arguments: &[&str]| {
            let output = Command::new(env!("CARGO_BIN_EXE_twintree"))
                .current_dir(directory.path())
                .args(arguments)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{:?}: {}",
                arguments,
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        run(&["init", "--local", "local", "--remote-dir", "remote"]);
        run(&["scan"]);
        run(&["save-plan"]);
        run(&["execute-new-file", "1"]);
        assert_eq!(
            String::from_utf8_lossy(&run(&["show-execution", "1"]).stdout).trim(),
            "done"
        );
        run(&["execute-new-file", "1"]);
        run(&["cleanup-execution", "1"]);
        assert_eq!(
            String::from_utf8_lossy(&run(&["show-cleanup", "1"]).stdout).trim(),
            "done"
        );
        run(&["cleanup-execution", "1"]);
        assert!(
            !directory
                .path()
                .join(destination)
                .join(".twintree-stage-1-0")
                .exists()
        );
        assert_eq!(
            fs::read(directory.path().join(destination).join("file")).unwrap(),
            b"original"
        );
        run(&["scan"]);
        let output = run(&["plan", "--json"]);
        let graph: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(graph["nodes"][0]["operation"]["kind"], "commit_baseline");
    }
}
