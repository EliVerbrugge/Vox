//! Deterministic math for simulation code.
//!
//! `f32::sin`, `cos`, `powf`, … call the platform's math library, which differs between native
//! builds (the dedicated server) and WASM (browser clients). Replays, saves and the hash checks
//! need every machine to compute bit-identical results, so simulation code uses these pure-Rust versions
//! instead. (`+ - * /` and `sqrt` are exactly specified by IEEE 754 and are fine as they are.)
//!
//! Rendering and UI code may keep using the std versions.

#[inline]
pub fn sin(x: f32) -> f32 {
    libm::sinf(x)
}

#[inline]
pub fn cos(x: f32) -> f32 {
    libm::cosf(x)
}

#[inline]
pub fn atan2(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

#[inline]
pub fn powf(x: f32, y: f32) -> f32 {
    libm::powf(x, y)
}

#[inline]
pub fn exp(x: f32) -> f32 {
    libm::expf(x)
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_known_values() {
        assert_eq!(super::sin(0.0), 0.0);
        assert!((super::cos(std::f32::consts::PI) + 1.0).abs() < 1e-6);
        // A fixed bit pattern: this must never change between platforms or releases.
        assert_eq!(super::sin(1.0).to_bits(), 0x3f57_6aa4);
    }
}
