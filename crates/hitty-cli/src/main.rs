mod address;
mod ask;
mod backend;
mod cli;
mod commands;
mod gui;
mod keys;
mod output;
mod resolve;
mod screen;
mod server;
mod status;
mod stdio;
mod target;
#[cfg(test)]
mod testbed;

use clap::Parser;

fn main() -> std::process::ExitCode {
    // A pane-local `hitty-agent-bin\codex.exe` wrapper lives in %TEMP% outside
    // the Preview extraction root and needs the pane's inherited HITTY_PANE.
    // Forward to the real Codex binary before Preview path/env checks run.
    #[cfg(windows)]
    hitty_core::daemon::codex_launch::run_if_launcher();
    hitty_core::preview::initialize();
    if hitty_core::core::agent_hooks::try_run_from_args_os() {
        return std::process::ExitCode::SUCCESS;
    }
    // Before the first byte goes out, and before clap can print a usage error.
    stdio::end_pipelines_quietly();
    let cli = cli::Cli::parse();
    let json = cli.json;
    let quiet = cli.quiet;
    let ctx = address::Context::from_env();
    let mut backend = backend::RealBackend::new(cli.machine.clone());
    match commands::execute(cli, &ctx, &mut backend) {
        // `run` stands in for the command it launched, so its exit code is
        // ours. The report rides along anyway: --json must not go silent just
        // because the verb also carries an exit code.
        Ok(commands::Outcome::Exit(code, report)) => {
            // No flush needed before the exit below: `stdio::out` already did.
            emit(report, json, quiet);
            std::process::exit(code)
        }
        Ok(commands::Outcome::Report(report)) => {
            emit(report, json, quiet);
            std::process::ExitCode::SUCCESS
        }
        // --quiet suppresses output on success, not the reason for a failure:
        // swallowing this leaves a bare exit code and nothing to debug.
        Err(e) => {
            eprintln!("hitty: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn emit(report: commands::Report, json: bool, quiet: bool) {
    if quiet {
        return;
    }
    if json {
        if !report.json.is_null() {
            stdio::line(&report.json.to_string());
        }
    } else if !report.human.is_empty() {
        stdio::out(ensure_newline(report.human).as_bytes());
    }
}

fn ensure_newline(mut s: String) -> String {
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}
