fn main() {
    println!(
        "cargo::rustc-env=BUILD_TIME={}",
        jiff::Timestamp::now().as_second()
    );
}
