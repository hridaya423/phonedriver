use std::process::ExitCode;

use phonedriver::commands::{command, start};

fn main() -> ExitCode {
    start(command().get_matches())
}
