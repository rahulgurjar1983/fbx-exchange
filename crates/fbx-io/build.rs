#![doc = "Rebuilds the crate when a migration is added, since refinery embeds them at compile time."]

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
