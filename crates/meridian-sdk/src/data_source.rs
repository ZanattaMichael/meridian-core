//! Data sources: the values of a `Data` layer that reads `from:` a plugin
//! (decision 0114).

use crate::Data;

/// What the host asks a data source for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataSourceRequest {
    /// The name the layer gives as `from:`, one of [`DataSource::sources`].
    pub source: String,
    /// The layer's `settings`, literal.
    pub settings: Data,
    /// The directory of the `Data` document, as an absolute path.
    pub root: String,
}

/// Reads values from somewhere outside the repository, for a `Data`
/// layer. It reads and changes nothing. What it gives is data: the host
/// places every value literally and never evaluates it.
pub trait DataSource: Send + Sync {
    /// The names a layer can give as `from:`.
    fn sources(&self) -> Vec<String>;

    /// The layer's values, or why they cannot be read.
    fn read(&self, request: &DataSourceRequest) -> Result<Data, String>;
}
