fn run(n: usize) -> f64 {
    let mut a: Vec<Vec<f64>> = vec![];
    for i in 0..n {
        a.push((0..n).map(|j| (i + j) as f64).collect());
    }
    let mut t = 0.0;
    for i in 0..n {
        for j in 0..n {
            let mut s = 0.0;
            for k in 0..n {
                s += a[i][k] * a[k][j];
            }
            t += s;
        }
    }
    t
}
fn main() {
    println!("{}", run(std::hint::black_box(SIZE)))
}
