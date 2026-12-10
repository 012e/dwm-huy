pub type CompResult<T> = Result<T, Die>;

#[derive(Debug)]
pub enum Die {
    Stdout(String),
    Stderr(String),
}

impl Die {
    pub fn stdout<T>(msg: String) -> CompResult<T> {
        Err(Die::Stdout(msg))
    }

    pub fn stderr<T>(msg: String) -> CompResult<T> {
        Err(Die::Stderr(msg))
    }
}
