#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::compiler_smoke_value(), 42);
    }
}
