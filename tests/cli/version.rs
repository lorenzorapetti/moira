use serde_json::json;

use crate::sandbox::Sandbox;

#[test]
fn reports_the_protocol_and_the_installed_wt_as_json() {
    let sandbox = Sandbox::new();
    let installed = sandbox.command("wt").arg("--version").output().unwrap();
    let installed = String::from_utf8(installed.stdout).unwrap();
    // Release builds print `wt v0.85.1`, others `wt 0.84.0`.
    let installed = installed.trim().trim_start_matches("wt ");
    let installed = installed.trim_start_matches('v');

    let run = sandbox.moira(&["version", "--json"]);

    assert_eq!(
        run.json(),
        json!({"protocol": 1, "wt": {"version": installed, "supported": true}})
    );
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn says_whether_wt_is_supported() {
    let run = Sandbox::with_stub_wt("0.84.0").moira(&["version"]);

    assert_eq!(run.stdout, "protocol 1\nwt 0.84.0 (supported)\n");
    assert_eq!(run.stderr, "");
    assert_eq!(run.code, Some(0));
}

#[test]
fn an_unsupported_wt_gives_one_warning_and_keeps_working() {
    for version in ["0.83.9", "0.85.2", "1.0.0"] {
        let sandbox = Sandbox::with_stub_wt(version);

        let run = sandbox.moira(&["version"]);
        assert_eq!(
            run.stdout,
            format!("protocol 1\nwt {version} (not supported)\n")
        );
        assert_eq!(
            run.stderr,
            format!("warning: wt {version} is outside the supported range, 0.84.0 to 0.85.1\n")
        );
        assert_eq!(run.code, Some(0));

        let run = sandbox.moira(&["version", "--json"]);
        assert_eq!(
            run.json(),
            json!({"protocol": 1, "wt": {"version": version, "supported": false}})
        );
        assert_eq!(run.stderr.lines().count(), 1);
        assert_eq!(run.code, Some(0));
    }
}
