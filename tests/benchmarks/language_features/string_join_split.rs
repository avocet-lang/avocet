fn run(n: i64) -> usize {
    let xs: Vec<String> = (0..n).map(|i| format!("item{i}")).collect();
    let t = xs.join(",");
    t.split(',').map(String::from).collect::<Vec<_>>().len() + t.len()
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
