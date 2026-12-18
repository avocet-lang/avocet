fn run(n: i64) -> usize {
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(std::hint::black_box("ab"));
    }
    s.len()
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
