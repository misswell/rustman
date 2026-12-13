#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKind {
    Request,
    Parse,
    Format,
    OAuth,
    Graphql,
}

impl JobKind {
    pub(crate) const COUNT: usize = 5;

    pub(crate) const fn index(self) -> usize {
        match self {
            JobKind::Request => 0,
            JobKind::Parse => 1,
            JobKind::Format => 2,
            JobKind::OAuth => 3,
            JobKind::Graphql => 4,
        }
    }
}
