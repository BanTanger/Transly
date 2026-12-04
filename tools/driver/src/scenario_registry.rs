use std::fmt;

pub type ScenarioFn = fn(&[String]) -> Result<(), String>;

#[derive(Clone, Copy, Debug)]
pub struct ScenarioDescriptor {
    pub id: &'static str,
    pub description: &'static str,
    pub run: ScenarioFn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    EmptyScenarioId,
    DuplicateScenarioId { id: &'static str },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::EmptyScenarioId => formatter.write_str("scenario id is empty"),
            RegistryError::DuplicateScenarioId { id } => {
                write!(formatter, "duplicate scenario id: {id}")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Debug)]
pub struct Registry {
    scenarios: Vec<ScenarioDescriptor>,
}

impl Registry {
    pub fn new(
        descriptors: impl IntoIterator<Item = ScenarioDescriptor>,
    ) -> Result<Self, RegistryError> {
        let mut scenarios: Vec<ScenarioDescriptor> = descriptors.into_iter().collect();
        if scenarios.iter().any(|descriptor| descriptor.id.is_empty()) {
            return Err(RegistryError::EmptyScenarioId);
        }
        scenarios.sort_by_key(|descriptor| descriptor.id);
        for pair in scenarios.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(RegistryError::DuplicateScenarioId { id: pair[0].id });
            }
        }
        Ok(Self { scenarios })
    }

    pub fn descriptors(&self) -> &[ScenarioDescriptor] {
        &self.scenarios
    }

    pub fn find(&self, id: &str) -> Option<&ScenarioDescriptor> {
        self.scenarios.iter().find(|descriptor| descriptor.id == id)
    }
}

include!(concat!(env!("OUT_DIR"), "/scenarios_generated.rs"));

pub fn discover() -> Result<Registry, RegistryError> {
    Registry::new(collect_scenarios())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop(_: &[String]) -> Result<(), String> {
        Ok(())
    }

    fn descriptor(id: &'static str) -> ScenarioDescriptor {
        ScenarioDescriptor {
            id,
            description: "test scenario",
            run: noop,
        }
    }

    #[test]
    fn orders_descriptors_by_id() {
        let registry = Registry::new([descriptor("subtitle"), descriptor("engine")]).unwrap();

        let ids: Vec<&str> = registry
            .descriptors()
            .iter()
            .map(|descriptor| descriptor.id)
            .collect();
        assert_eq!(ids, vec!["engine", "subtitle"]);
    }

    #[test]
    fn rejects_duplicate_scenario_ids() {
        let error = Registry::new([descriptor("engine"), descriptor("engine")]).unwrap_err();

        assert_eq!(
            error,
            RegistryError::DuplicateScenarioId { id: "engine" }
        );
        assert_eq!(error.to_string(), "duplicate scenario id: engine");
    }

    #[test]
    fn rejects_empty_scenario_id() {
        let error = Registry::new([descriptor("")]).unwrap_err();

        assert_eq!(error, RegistryError::EmptyScenarioId);
    }

    #[test]
    fn finds_scenarios_by_id() {
        let registry = Registry::new([descriptor("engine")]).unwrap();

        assert_eq!(registry.find("engine").map(|scenario| scenario.id), Some("engine"));
        assert!(registry.find("subtitle").is_none());
    }

    #[test]
    fn discovers_the_generated_registry() {
        let registry = discover().expect("generated scenario registry");

        assert!(registry
            .descriptors()
            .windows(2)
            .all(|pair| pair[0].id < pair[1].id));
    }
}
