use std::process::ExitCode;

use phonedriver::commands::{command, forwarded, start};

fn main() -> ExitCode {
    start(command().get_matches_from(forwarded(std::env::args_os())))
}
