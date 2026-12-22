use fabro_test::{fabro_snapshot, test_context};

#[test]
fn set_help() {
    let context = test_context!();
    let mut cmd = context.command();
    cmd.args(["acp", "credentials", "set", "--help"]);
    fabro_snapshot!(context.filters(), cmd, @"
    success: true
    exit_code: 0
    ----- stdout -----
    Store your value for one of an agent's credential slots, read from stdin (or a prompt when stdin is a terminal)

    Usage: fabro acp credentials set [OPTIONS] <AGENT> <NAME>

    Arguments:
      <AGENT>  The agent's id, as `fabro acp credentials list` shows it
      <NAME>   The slot's name, such as CLAUDE_CODE_OAUTH_TOKEN

    Options:
          --json              Output as JSON [env: FABRO_JSON=]
          --debug             Enable DEBUG-level logging (default is INFO) [env: FABRO_DEBUG=]
          --no-upgrade-check  Disable automatic upgrade check [env: FABRO_NO_UPGRADE_CHECK=true]
          --quiet             Suppress non-essential output [env: FABRO_QUIET=]
          --verbose           Enable verbose output [env: FABRO_VERBOSE=]
      -h, --help              Print help
    ----- stderr -----
    ");
}
