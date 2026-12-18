use std::collections::HashMap;
fn run(n: i64) -> i64 {
    let mut m: HashMap<String, i64> = HashMap::new();
    for i in 0..n {
        m.insert(format!("key{i}"), i);
    }
    let mut s = 0;
    for i in 0..n {
        s += m[&format!("key{i}")];
    }
    s
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
