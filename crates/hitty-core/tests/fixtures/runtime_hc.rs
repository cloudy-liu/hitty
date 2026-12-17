use std::{
    fs::{self, OpenOptions},
    io::{BufRead, Read, Write},
};

fn main() {
    let binary = std::env::current_exe().unwrap();
    let argument = std::env::args().nth(1).unwrap_or_default();
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(binary.with_extension("calls"))
            .unwrap(),
        "{argument}"
    )
    .unwrap();
    if argument == "--version" {
        println!(
            "hc {}",
            fs::read_to_string(binary.with_extension("version")).unwrap()
        );
    } else if argument == "connect" {
        let mut input = std::io::stdin().lock();
        let mut request = String::new();
        input.read_line(&mut request).unwrap();
        println!(
            "{}",
            fs::read_to_string(binary.with_extension("hello")).unwrap()
        );
        std::io::stdout().flush().unwrap();
        let mut rest = Vec::new();
        let _ = input.read_to_end(&mut rest);
    } else {
        std::process::exit(42);
    }
}
