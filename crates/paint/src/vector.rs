use std::ops::Range;

pub type Point = [f32; 3];

pub fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn subtract(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale(a: Point, factor: f32) -> Point {
    a.map(|value| value * factor)
}

pub fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn length(a: Point) -> f32 {
    dot(a, a).sqrt()
}

pub fn unit(a: Point) -> Point {
    let size = length(a);
    if size > 1e-20 { scale(a, 1.0 / size) } else { [0.0; 3] }
}

pub fn bend(a: Point, b: Point, from: Point, to: Point) -> f32 {
    let angle = 2.0 * (0.5 * length(subtract(a, b))).clamp(0.0, 1.0).asin();
    if dot(subtract(b, a), subtract(to, from)) < 0.0 { angle } else { -angle }
}

pub fn fill<Value: Copy + Default + Send>(count: usize, make: impl Fn(usize) -> Value + Sync) -> Vec<Value> {
    let mut values = vec![Value::default(); count];
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(8));
    let size = count.div_ceil(threads).max(4096);
    std::thread::scope(|scope| {
        for (index, chunk) in values.chunks_mut(size).enumerate() {
            let make = &make;
            scope.spawn(move || {
                let range: Range<usize> = index * size..index * size + chunk.len();
                for (value, at) in chunk.iter_mut().zip(range) {
                    *value = make(at);
                }
            });
        }
    });
    values
}

pub fn spread_out<Value: Copy + Default + Send>(count: usize, make: impl Fn(usize) -> Value + Sync) -> Vec<Value> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(8));
    let mut values = vec![Value::default(); count];
    let parts: Vec<Vec<(usize, Value)>> = std::thread::scope(|scope| {
        let work = || {
            let mut done = Vec::new();
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if index >= count {
                    return done;
                }
                done.push((index, make(index)));
            }
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running.into_iter().filter_map(|one| one.join().ok()).collect()
    });
    parts.into_iter().flatten().for_each(|(index, value)| values[index] = value);
    values
}
