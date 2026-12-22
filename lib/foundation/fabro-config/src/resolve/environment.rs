use std::path::Path;

use fabro_types::settings::run::{
    DockerfileSource, EnvironmentBootstrapSettings, EnvironmentImageSettings,
    EnvironmentLifecycleSettings, EnvironmentNetworkMode, EnvironmentNetworkSettings,
    EnvironmentResourcesSettings, EnvironmentSettings, RunEnvironmentSettings,
};
use fabro_types::{BundledProvider, SandboxProviderKind, boat_size};

use super::ResolveError;
use crate::{
    Combine, EnvironmentBootstrapLayer, EnvironmentDockerfileLayer, EnvironmentImageLayer,
    EnvironmentLayer, EnvironmentLifecycleLayer, EnvironmentNetworkLayer,
    EnvironmentResourcesLayer, MergeMap, RunEnvironmentLayer,
};

pub(crate) fn resolve_run_environment(
    layer: Option<&RunEnvironmentLayer>,
    catalog: &MergeMap<EnvironmentLayer>,
    errors: &mut Vec<ResolveError>,
) -> RunEnvironmentSettings {
    let layer = layer.expect("defaults.toml should provide run.environment defaults");
    let id = layer.id.clone().unwrap_or_else(|| {
        errors.push(ResolveError::Missing {
            path: "run.environment.id".to_string(),
        });
        "default".to_string()
    });

    let Some(base) = catalog.get(&id) else {
        errors.push(ResolveError::Invalid {
            path:   "run.environment.id".to_string(),
            reason: format!("unknown environment: {id}"),
        });
        return RunEnvironmentSettings::from_environment(id, EnvironmentSettings::default());
    };

    let merged = layer
        .clone()
        .into_environment_override()
        .combine(base.clone());
    let environment = resolve_environment_fields(&merged, "run.environment", errors);
    validate_provider_capabilities(&environment, "run.environment", errors);
    RunEnvironmentSettings::from_environment(id, environment)
}

pub fn resolve_environment_layer(
    layer: &EnvironmentLayer,
    path: &str,
) -> Result<EnvironmentSettings, Vec<ResolveError>> {
    let mut errors = Vec::new();
    let environment = resolve_environment_fields(layer, path, &mut errors);
    validate_provider_capabilities(&environment, path, &mut errors);
    if errors.is_empty() {
        Ok(environment)
    } else {
        Err(errors)
    }
}

fn resolve_environment_fields(
    layer: &EnvironmentLayer,
    path: &str,
    errors: &mut Vec<ResolveError>,
) -> EnvironmentSettings {
    let provider = if let Some(raw) = layer.provider.as_deref() {
        parse_provider(raw, &format!("{path}.provider"), errors)
    } else {
        errors.push(ResolveError::Missing {
            path: format!("{path}.provider"),
        });
        SandboxProviderKind::LOCAL
    };

    let environment = EnvironmentSettings {
        provider,
        cwd: resolve_cwd(layer.cwd.as_deref(), &format!("{path}.cwd"), errors),
        image: resolve_image(layer.image.as_ref()),
        resources: resolve_resources(layer.resources.as_ref()),
        network: resolve_network(layer.network.as_ref(), &format!("{path}.network"), errors),
        lifecycle: resolve_lifecycle(layer.lifecycle.as_ref()),
        labels: layer.labels.clone().into_inner(),
        env: layer.env.clone().into_inner(),
    };
    environment
}

fn resolve_cwd(raw: Option<&str>, path: &str, errors: &mut Vec<ResolveError>) -> Option<String> {
    let raw = raw?;
    if raw.trim().is_empty() {
        errors.push(ResolveError::Invalid {
            path:   path.to_string(),
            reason: "cwd must not be empty".to_string(),
        });
        return None;
    }
    if !Path::new(raw).is_absolute() {
        errors.push(ResolveError::Invalid {
            path:   path.to_string(),
            reason: "cwd must be an absolute path".to_string(),
        });
        return None;
    }
    Some(raw.to_string())
}

fn parse_provider(raw: &str, path: &str, errors: &mut Vec<ResolveError>) -> SandboxProviderKind {
    match raw.parse::<SandboxProviderKind>() {
        Ok(provider) => provider,
        Err(error) => {
            errors.push(ResolveError::Invalid {
                path:   path.to_string(),
                reason: format!("invalid environment provider: {error}"),
            });
            SandboxProviderKind::LOCAL
        }
    }
}

fn resolve_image(layer: Option<&EnvironmentImageLayer>) -> EnvironmentImageSettings {
    let Some(layer) = layer else {
        return EnvironmentImageSettings::default();
    };
    EnvironmentImageSettings {
        docker:     layer.docker.clone(),
        dockerfile: layer.dockerfile.as_ref().map(dockerfile_source),
        snapshot:   layer.snapshot.clone(),
        bootstrap:  layer.bootstrap.as_ref().map(resolve_bootstrap),
    }
}

/// A bootstrap table fills what it leaves out from the defaults.
fn resolve_bootstrap(layer: &EnvironmentBootstrapLayer) -> EnvironmentBootstrapSettings {
    EnvironmentBootstrapSettings {
        enabled: layer.enabled.unwrap_or(true),
        path:    layer
            .path
            .clone()
            .unwrap_or_else(|| EnvironmentBootstrapSettings::DEFAULT_PATH.to_string()),
        timeout: layer
            .timeout
            .unwrap_or(EnvironmentBootstrapSettings::DEFAULT_TIMEOUT),
    }
}

fn resolve_resources(layer: Option<&EnvironmentResourcesLayer>) -> EnvironmentResourcesSettings {
    let Some(layer) = layer else {
        return EnvironmentResourcesSettings::default();
    };
    EnvironmentResourcesSettings {
        cpu:    layer.cpu,
        memory: layer.memory,
        disk:   layer.disk,
        size:   layer.size.clone(),
    }
}

fn resolve_network(
    layer: Option<&EnvironmentNetworkLayer>,
    path: &str,
    errors: &mut Vec<ResolveError>,
) -> EnvironmentNetworkSettings {
    let Some(layer) = layer else {
        return EnvironmentNetworkSettings::default();
    };

    for (index, cidr) in layer.allow.iter().enumerate() {
        if cidr.parse::<ipnet::IpNet>().is_err() {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.allow[{index}]"),
                reason: format!("invalid CIDR: {cidr}"),
            });
        }
    }

    let mode = match layer.mode.as_deref() {
        Some(raw) => parse_network_mode(raw, &format!("{path}.mode"), errors),
        None if layer.allow.is_empty() => EnvironmentNetworkMode::AllowAll,
        None => EnvironmentNetworkMode::CidrAllowList,
    };

    EnvironmentNetworkSettings {
        mode,
        allow: layer.allow.clone(),
    }
}

fn parse_network_mode(
    raw: &str,
    path: &str,
    errors: &mut Vec<ResolveError>,
) -> EnvironmentNetworkMode {
    if let Ok(mode) = raw.parse::<EnvironmentNetworkMode>() {
        mode
    } else {
        errors.push(ResolveError::Invalid {
            path:   path.to_string(),
            reason: format!("unknown environment network mode: {raw}"),
        });
        EnvironmentNetworkMode::AllowAll
    }
}

fn resolve_lifecycle(layer: Option<&EnvironmentLifecycleLayer>) -> EnvironmentLifecycleSettings {
    let Some(layer) = layer else {
        return EnvironmentLifecycleSettings::default();
    };
    EnvironmentLifecycleSettings {
        preserve:         layer.preserve.unwrap_or(false),
        stop_on_terminal: layer.stop_on_terminal.unwrap_or(true),
        auto_stop:        layer.auto_stop,
    }
}

fn dockerfile_source(dockerfile: &EnvironmentDockerfileLayer) -> DockerfileSource {
    match dockerfile {
        EnvironmentDockerfileLayer::Inline(text) => DockerfileSource::Inline(text.clone()),
        EnvironmentDockerfileLayer::Path { path } => DockerfileSource::Path { path: path.clone() },
    }
}

fn validate_provider_capabilities(
    environment: &EnvironmentSettings,
    path: &str,
    errors: &mut Vec<ResolveError>,
) {
    if environment.provider == SandboxProviderKind::BOAT {
        validate_boat(environment, path, errors);
    } else {
        refuse_boat_only_settings(environment, path, errors);
    }
    match environment.provider.bundled() {
        Some(BundledProvider::Local)
            if matches!(
                environment.network.mode,
                EnvironmentNetworkMode::Block | EnvironmentNetworkMode::CidrAllowList
            ) =>
        {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.network.mode"),
                reason: "local environments cannot enforce blocked or CIDR allow-list networking"
                    .to_string(),
            });
        }
        Some(BundledProvider::Docker)
            if environment.network.mode == EnvironmentNetworkMode::CidrAllowList =>
        {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.network.mode"),
                reason: "docker environments cannot enforce CIDR allow-list networking".to_string(),
            });
        }
        Some(BundledProvider::Daytona)
            if environment.image.docker.is_some() && environment.image.dockerfile.is_some() =>
        {
            errors.push(ResolveError::Invalid {
                path:   format!("{path}.image"),
                reason: "daytona environments accept either image.docker or image.dockerfile, not \
                         both"
                    .to_string(),
            });
        }
        // Plugin providers validate their own spec at create time.
        Some(_) | None => {}
    }
}

/// Boat machines run the plain Ubuntu machine or a saved snapshot, never a
/// Docker image, and come in four sizes.
fn validate_boat(environment: &EnvironmentSettings, path: &str, errors: &mut Vec<ResolveError>) {
    if environment.image.docker.is_some() || environment.image.dockerfile.is_some() {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.image"),
            reason: "boat environments do not run Docker images; use image.snapshot, or nothing \
                     for the plain machine with the repository's bootstrap script"
                .to_string(),
        });
    }
    if environment
        .image
        .snapshot
        .as_deref()
        .is_some_and(|snapshot| snapshot.trim().is_empty())
    {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.image.snapshot"),
            reason: "snapshot must not be empty".to_string(),
        });
    }
    if let Some(bootstrap) = environment.image.bootstrap.as_ref() {
        validate_bootstrap(bootstrap, &format!("{path}.image.bootstrap"), errors);
    }
    if let Err(error) = boat_size::choose_boat_size(&environment.resources) {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.resources.{}", error.field()),
            reason: error.to_string(),
        });
    }
}

fn validate_bootstrap(
    bootstrap: &EnvironmentBootstrapSettings,
    path: &str,
    errors: &mut Vec<ResolveError>,
) {
    let script = Path::new(&bootstrap.path);
    let inside_workspace = !bootstrap.path.trim().is_empty()
        && script.is_relative()
        && script.components().all(|component| {
            matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        });
    if !inside_workspace {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.path"),
            reason: "the bootstrap script's path must be relative to the workspace and stay \
                     inside it"
                .to_string(),
        });
    }
    if bootstrap.timeout.as_std().is_zero() {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.timeout"),
            reason: "timeout must be greater than zero".to_string(),
        });
    }
}

/// `size`, `snapshot` and `bootstrap` are Boat's; other providers have
/// images and CPU, memory and disk for these.
fn refuse_boat_only_settings(
    environment: &EnvironmentSettings,
    path: &str,
    errors: &mut Vec<ResolveError>,
) {
    let provider = &environment.provider;
    let mut refuse = |field: &str, instead: &str| {
        errors.push(ResolveError::Invalid {
            path:   format!("{path}.{field}"),
            reason: format!("{field} applies to boat environments only; {provider} uses {instead}"),
        });
    };
    if environment.resources.size.is_some() {
        refuse("resources.size", "resources.cpu, memory and disk");
    }
    if environment.image.snapshot.is_some() {
        refuse("image.snapshot", "image.docker or image.dockerfile");
    }
    if environment.image.bootstrap.is_some() {
        refuse("image.bootstrap", "its image to prepare the machine");
    }
}
