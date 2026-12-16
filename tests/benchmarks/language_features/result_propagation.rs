#[inline(never)]
fn f(i: i64) -> Result<i64, String> {
    if i < 0 {
        return Err("neg".into());
    }
    Ok(i + 1)
}
#[inline(never)]
fn g(i: i64) -> Result<i64, String> {
    Ok(f(i)? + 1)
}
fn run(n: i64) -> i64 {
    let mut s = 0;
    for i in 0..n {
        s += g(i).unwrap_or(0);
    }
    s
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
