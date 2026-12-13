//! acowork-runtime CLI entry point
use acowork_runtime::adapter::cli::Cli;
use clap::Parser;

fn main() -> acowork_runtime::model::error::Result<()> {
    let cli = Cli::parse();
    cli.run()
}
