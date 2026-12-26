// SPDX-License-Identifier: GPL-3.0-only
//! Print a sorted list of UEFI settings from an IFR dump or HII package.
use corepilot_hw::ifr::{MAX_INPUT, parse};
use std::io::Read;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os().nth(1).ok_or("Expected IFR file")?;
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut data)?;
    let doc = parse(&data)?;
    eprintln!(
        "{} form sets, {} forms, {} stores, {} questions, {} instructions",
        doc.sets,
        doc.forms,
        doc.stores,
        doc.questions.len(),
        doc.instructions.len()
    );
    print!("{}", doc.slim());
    Ok(())
}
