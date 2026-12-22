// The migrations are built into the program, so rebuild when they change.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
