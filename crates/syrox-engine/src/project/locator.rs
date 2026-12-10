use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use syrox_lang::{
    source::{Source, Span},
    syntax::{ItemKind, ParsedSources, StringPart},
};

use super::{CheckFailure, InputSite};

pub(super) struct InputLocator {
    pub(super) name: String,
    pub(super) relative: PathBuf,
    pub(super) modules: bool,
    pub(super) child: bool,
    pub(super) github: Option<crate::acquire::github::GithubLocator>,
    span: Span,
}

impl InputLocator {
    pub(super) fn site(&self, source: &Source) -> InputSite {
        InputSite::new(source, self.span)
    }

    pub(super) fn directory_error(
        &self,
        source: &Source,
        path: PathBuf,
        error: CheckFailure,
    ) -> CheckFailure {
        if matches!(&error, CheckFailure::Inspect { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
        {
            CheckFailure::MissingInputDirectory {
                site: self.site(source),
                name: self.name.clone(),
                path,
            }
        } else {
            error
        }
    }
}

pub(super) fn root_input_locators(
    parsed: &ParsedSources,
    source: &Source,
) -> Result<Vec<InputLocator>, CheckFailure> {
    let mut names = HashSet::new();
    let mut locators = Vec::new();
    let main = parsed
        .iter()
        .next()
        .expect("main source was parsed")
        .program();
    for item in &main.items {
        let ItemKind::Inputs(inputs) = &item.kind else {
            continue;
        };
        for input in &inputs.entries {
            if !names.insert(input.name.text.clone()) {
                return Err(CheckFailure::DuplicateInputName {
                    site: InputSite::new(source, input.name.span),
                    name: input.name.text.clone(),
                });
            }
            let locator = decode_plain_string(&input.value).ok_or_else(|| {
                CheckFailure::UnsupportedLocator {
                    site: InputSite::new(source, input.value.span),
                    name: input.name.text.clone(),
                    locator: input.value.source.clone(),
                }
            })?;
            if locator.starts_with("github:") {
                locators.push(InputLocator {
                    name: input.name.text.clone(),
                    relative: PathBuf::new(),
                    modules: false,
                    child: true,
                    github: Some(crate::acquire::github::GithubLocator::parse(
                        &locator,
                    )?),
                    span: input.value.span,
                });
                continue;
            }
            let (relative, modules, child) =
                if let Some(relative) = locator.strip_prefix("path:../") {
                    (relative, false, true)
                } else if let Some(relative) = locator.strip_prefix("path:") {
                    (relative, false, false)
                } else if let Some(relative) = locator.strip_prefix("modules:") {
                    (relative, true, false)
                } else {
                    return Err(CheckFailure::UnsupportedLocator {
                        site: InputSite::new(source, input.value.span),
                        name: input.name.text.clone(),
                        locator,
                    });
                };
            let original = Path::new(relative);
            let Some(relative) = normalize_relative_input(original).filter(|relative| {
                !child
                    || (!relative.as_os_str().is_empty()
                        && original.as_os_str() == relative.as_os_str())
            }) else {
                return Err(CheckFailure::UnsafeInputPath {
                    site: InputSite::new(source, input.value.span),
                    name: input.name.text.clone(),
                    path: PathBuf::from(locator),
                });
            };
            locators.push(InputLocator {
                name: input.name.text.clone(),
                relative,
                modules,
                child,
                github: None,
                span: input.value.span,
            });
        }
    }
    Ok(locators)
}

fn decode_plain_string(value: &syrox_lang::syntax::StringLiteral) -> Option<String> {
    let mut decoded = String::new();
    for part in &value.parts {
        let StringPart::Text {
            source,
            ..
        } = part
        else {
            return None;
        };
        let mut chars = source.chars();
        while let Some(character) = chars.next() {
            if character != '\\' {
                decoded.push(character);
                continue;
            }
            decoded.push(match chars.next()? {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '$' => '$',
                _ => return None,
            });
        }
    }
    Some(decoded)
}

fn normalize_relative_input(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(component) => normalized.push(component),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(normalized)
}
