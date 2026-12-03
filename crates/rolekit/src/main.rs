fn main() {
    std::process::exit(rolekit::cli::main(std::env::args().skip(1).collect()));
}
