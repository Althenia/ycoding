use std::marker::PhantomData;
use ycoding_store::{Error, IndexDefinition, TableSpec};

pub struct Cut<T>(PhantomData<T>);

impl<T: TableSpec> TableSpec for Cut<T> {
    type Record = T::Record;
    const NAME: &'static str = T::NAME;
    const INDEXES: &'static [IndexDefinition] = T::INDEXES;

    fn primary_key(record: &T::Record) -> Vec<u8> {
        T::primary_key(record)
    }

    fn encode(record: &T::Record) -> Result<Vec<u8>, Error> {
        let mut bytes = T::encode(record)?;
        bytes.truncate(bytes.len() / 2);
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<T::Record, Error> {
        T::decode(bytes)
    }

    fn index_key(index: &IndexDefinition, record: &T::Record) -> Result<Option<Vec<u8>>, Error> {
        T::index_key(index, record)
    }
}
