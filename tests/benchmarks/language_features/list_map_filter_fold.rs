fn run(n: i64) -> i64 {
    let mut xs = vec![];
    for i in 0..n {
        xs.push(i);
    }
    let ys: Vec<i64> = xs.iter().map(|x| x * 3).filter(|x| x % 2 == 0).collect();
    ys.iter().sum()
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
