pub fn soft_limit(io: &mut [f32]) {
    const KNEE: f32 = 0.9;
    for x in io.iter_mut() {
        let a = x.abs();
        if a > KNEE {
            *x = x.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_keeps_quiet_samples_and_bounds_loud_ones() {
        let mut x = vec![0.5, -0.89, 0.95, -3.0, 40.0];
        soft_limit(&mut x);
        assert_eq!(x[0], 0.5);
        assert_eq!(x[1], -0.89);
        assert!(x[2] > 0.9 && x[2] < 0.95);
        assert!(x[3] >= -1.0 && x[3] < -0.99);
        assert!(x[4] <= 1.0 && x[4] > 0.99);
    }
}
