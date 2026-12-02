//! java.util.Random clone. (Populated in an upcoming commit.)
pub struct JavaRandom {
    _seed: u64,
}

impl JavaRandom {
    pub fn new(_seed: i64) -> Self {
        JavaRandom { _seed: 0 }
    }
}
