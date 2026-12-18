use std::collections::HashMap;
fn run(n: i64) -> i64 {
    let mut m: HashMap<i64, i64> = HashMap::new();
    m.insert(0, 0);
    for i in 0..n {
        m.insert(i * 7919 % 1000003, i);
    }
    let mut s = 0;
    for i in 0..n {
        s += m[&(i * 7919 % 1000003)];
    }
    s
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
