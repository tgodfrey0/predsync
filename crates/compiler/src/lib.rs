/// Returns a fixed value used by the M0 scaffolding smoke test.
pub fn compiler_smoke_value() -> u8 {
    42
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::compiler_smoke_value(), 42);
    }
}
