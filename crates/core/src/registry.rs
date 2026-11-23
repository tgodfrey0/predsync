//! Explicit runtime registry for custom predictor models (alloc-only).

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;

use predsync_schema::FieldSchema;

use crate::ConfigError;
use crate::encoder::FieldInfo;
use crate::predictor::{ConformanceError, Predictor, check_predictor};

/// Factory for a runtime custom predictor model.
pub type PredictorFactory =
    Box<dyn Fn(&FieldSchema, &FieldInfo) -> Box<dyn Predictor> + Send + Sync>;

/// Explicit registry mapping custom predictor names to runtime factories.
#[derive(Default)]
pub struct PredictorRegistry {
    models: BTreeMap<String, PredictorFactory>,
}

impl core::fmt::Debug for PredictorRegistry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PredictorRegistry")
            .field(
                "models",
                &self.models.keys().collect::<alloc::vec::Vec<_>>(),
            )
            .finish()
    }
}

impl PredictorRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a runtime custom model factory.
    pub fn register_model<F>(&mut self, name: impl Into<String>, factory: F)
    where
        F: Fn(&FieldSchema, &FieldInfo) -> Box<dyn Predictor> + Send + Sync + 'static,
    {
        self.models.insert(name.into(), Box::new(factory));
    }

    /// Register a runtime model and run conformance check on a sample predictor.
    pub fn register_model_checked<F>(
        &mut self,
        name: impl Into<String>,
        factory: F,
        trace: &str,
        spec: &FieldSchema,
        field: &FieldInfo,
    ) -> Result<(), ConformanceError>
    where
        F: Fn(&FieldSchema, &FieldInfo) -> Box<dyn Predictor> + Send + Sync + 'static,
    {
        let name = name.into();
        let mut sample = factory(spec, field);
        check_predictor(sample.as_mut(), trace)?;
        self.models.insert(name, Box::new(factory));
        Ok(())
    }

    /// Build a predictor by registered custom name.
    pub fn build(
        &self,
        name: &str,
        spec: &FieldSchema,
        field: &FieldInfo,
    ) -> Result<Box<dyn Predictor>, ConfigError> {
        let Some(factory) = self.models.get(name) else {
            return Err(ConfigError::InvalidSchema(alloc::format!(
                "unknown custom predictor model '{name}': not registered in PredictorRegistry"
            )));
        };
        Ok(factory(spec, field))
    }

    /// Returns true if name is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.models.contains_key(name)
    }
}
