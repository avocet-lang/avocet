fn run(n: i64) -> i64 {
    let s = "abcdefgh".repeat(n as usize / 8);
    let mut c = 0;
    for ch in s.chars() {
        if std::hint::black_box(ch) == 'c' {
            c += 1
        }
    }
    c
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
