pub mod config;
pub mod ignore;
pub mod model;
pub mod protocol;
pub mod scanner;
pub mod versioner;

#[cfg(test)]
mod tests {
    #[test]
    fn it_works() {
        // lib crate is load-bearing — all modules are reachable
    }
}
