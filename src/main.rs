use clap::error::ErrorKind;
use clap::Parser;
use owo_colors::OwoColorize;

use icli::cli::Cli;
use icli::help::render_help_for_args;

fn main() {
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

    if let Err(err) = icli::cli::run(cli) {
        eprintln!("{} {err}", "Error:".red().bold());
        std::process::exit(1);
    }
}
