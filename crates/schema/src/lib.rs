#![no_std]

extern crate alloc;

#[cfg(test)]
mod tests {
    #[test]
    fn smoke_test() {
        assert_eq!(crate::schema_smoke_value(), 42);
    }
}
