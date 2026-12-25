use clap::error::ErrorKind;
use clap::Parser;
use owo_colors::OwoColorize;

use icli::cli::Cli;
use icli::help::render_help_for_args;

fn main() {
    icli::core::cancel::install_ctrlc_handler();
    let raw_args: Vec<String> = std::env::args().collect();

    let cli = match Cli::try_parse_from(&raw_args) {
        Ok(cli) => cli,
        Err(err) => match err.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                println!("{}", render_help_for_args(&raw_args));
                std::process::exit(0);
            }
            _ => err.exit(),
        },
    };

    let json_mode = cli.json;
    let result = icli::cli::run(cli);
    if icli::core::cancel::is_cancelled() {
        if json_mode {
            eprintln!("{}", serde_json::json!({ "error": "cancelled" }));
        } else {
            eprintln!("{} Operation cancelled by user.", "Cancelled:".yellow().bold());
        }
        std::process::exit(130);
    }
    if let Err(err) = result {
        if json_mode {
            eprintln!("{}", serde_json::json!({ "error": err.to_string() }));
        } else {
            eprintln!("{} {err}", "Error:".red().bold());
        }
        std::process::exit(1);
    }
}
