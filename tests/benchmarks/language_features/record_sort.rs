#[derive(Clone)]
struct P {
    x: i64,
    n: String,
}
fn run(n: i64) -> i64 {
    let mut xs = vec![];
    for i in 0..n {
        xs.push(P {
            x: i * 7919 % 1000003,
            n: "p".into(),
        });
    }
    let mut ys = xs.clone();
    ys.sort_by(|a, b| a.x.cmp(&b.x));
    ys[0].x + ys[n as usize - 1].x + (ys[0].n.len() as i64 - 1)
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
