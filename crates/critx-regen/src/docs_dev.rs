//! Native development adapter. The ordinary CLI renders captured source bytes,
//! not a second Markdown implementation and never an arbitrary shell builder.
use super::*;
use regen_build::host::HostRoot;
use regen_core::{Cancellation, Error};
use regen_dev::{
    editor::{self, CatalogRequest, SourceLocator},
    service::{self, Binding, Captured, Inventory, Product, Sources},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

pub(super) fn run(mut args: Arguments) -> Result<()> {
    ensure!(
        args.offline,
        "documentation development requires --offline for portable generation-relative links"
    );
    ensure!(
        args.http.ip().is_loopback(),
        "development HTTP must bind loopback"
    );
    let session = args
        .session
        .clone()
        .context("--dev requires --session ID")?;
    args.source = fs::canonicalize(&args.source)?;
    args.shared_source = args.shared_source.map(fs::canonicalize).transpose()?;
    args.artifact_root = args.artifact_root.map(fs::canonicalize).transpose()?;
    args.showcase = args.showcase.map(fs::canonicalize).transpose()?;
    // The example projects are sources like any other: every file is captured into the
    // generation's snapshot, so a build reads one consistent copy and a saved file rebuilds.
    args.atlas_root = args.atlas_root.map(fs::canonicalize).transpose()?;
    args.example_formats = args.example_formats.map(fs::canonicalize).transpose()?;
    if let Some(path) = &args.case_book {
        require_file(path).context("cannot read --case-book")?;
        args.case_book = Some(fs::canonicalize(path)?);
    }
    if !args.suite_shell {
        args.glossary = Some(fs::canonicalize(
            args.glossary
                .unwrap_or_else(|| args.source.join("../glossary.json")),
        )?);
    }
    let output = fs::canonicalize(args.output.parent().context("output needs a parent")?)?.join(
        args.output
            .file_name()
            .context("output must name a new directory")?,
    );
    args.output = output.clone();
    let mut paths: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut add = |suggested: &str, root: &Path| -> String {
        if let Some((id, _)) = paths.iter().find(|(_, existing)| *existing == root) {
            return id.clone();
        }
        paths.insert(suggested.to_owned(), root.to_owned());
        suggested.to_owned()
    };
    let source = add("source", &args.source);
    let shared = args.shared_source.as_deref().map(|p| add("shared", p));
    let artifacts = args.artifact_root.as_deref().map(|p| add("artifacts", p));
    let mut file = |name: &str, path: Option<&Path>| {
        path.map(|path| -> Result<Binding> {
            Ok(Binding {
                root: add(name, path.parent().context("source parent missing")?),
                path: path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("non-UTF-8 source name")?
                    .into(),
            })
        })
        .transpose()
    };
    let glossary = file("glossary", args.glossary.as_deref())?;
    let showcase = file("showcase", args.showcase.as_deref())?;
    let case_book = file("case-book", args.case_book.as_deref())?;
    let projects = args.atlas_root.as_deref().map(|p| add("projects", p));
    let formats = args.example_formats.as_deref().map(|p| add("formats", p));
    for root in paths.values() {
        ensure!(
            !output.starts_with(root),
            "development output must be outside every selected source root"
        );
    }
    let roots = paths
        .iter()
        .map(|(id, path)| Ok((id.clone(), Arc::new(HostRoot::authorize(path)?))))
        .collect::<Result<_>>()?;
    let address = args.http;
    let mut builder = DocumentationBuilder {
        args,
        session: session.clone(),
        paths,
        roots,
        source,
        shared,
        artifacts,
        glossary,
        showcase,
        case_book,
        projects,
        formats,
    };
    regen_dev::service_run::run(
        service::Session::development(&session, service::Limits::documentation())?,
        address,
        Some(regen_dev::service_run::Development {
            builder: &mut builder,
            output: &output,
            interval: Duration::from_secs(1),
        }),
    )?;
    Ok(())
}

struct DocumentationBuilder {
    args: Arguments,
    session: String,
    paths: BTreeMap<String, PathBuf>,
    roots: BTreeMap<String, Arc<HostRoot>>,
    source: String,
    shared: Option<String>,
    artifacts: Option<String>,
    glossary: Option<Binding>,
    showcase: Option<Binding>,
    case_book: Option<Binding>,
    projects: Option<String>,
    formats: Option<String>,
}
fn failure(error: anyhow::Error) -> Error {
    let uncertain = error.chain().any(|cause| {
        cause
            .downcast_ref::<Error>()
            .is_some_and(|native| native.code == "service_uncertain")
    });
    Error::invalid(
        if uncertain {
            "service_uncertain"
        } else {
            "documentation_development"
        },
        diagnostic(&error),
    )
}
impl service::Builder for DocumentationBuilder {
    fn sources(&mut self) -> regen_core::Result<Sources> {
        self.select().map_err(failure)
    }
    fn build(
        &mut self,
        captured: &[Captured],
        generation: &str,
        output: &Path,
        cancel: &dyn Cancellation,
    ) -> regen_core::Result<Product> {
        self.render(captured, generation, output, cancel)
            .map_err(failure)
    }
}
impl DocumentationBuilder {
    fn select(&self) -> Result<Sources> {
        let mut bindings = BTreeSet::new();
        for section in ["content", "assets", "public"] {
            let directory = self.args.source.join(section);
            if directory.try_exists()? {
                self.walk(&self.source, &directory, &mut bindings)?;
            }
        }
        if self.args.suite_shell {
            let templates = self.args.source.join("templates");
            if entry_exists(&templates)? {
                self.walk(&self.source, &templates, &mut bindings)?;
            }
        } else {
            let root = self.shared.as_ref().unwrap_or(&self.source);
            let path = self
                .args
                .shared_source
                .as_ref()
                .unwrap_or(&self.args.source);
            self.walk(root, &path.join("templates"), &mut bindings)?;
        }
        if let Some(shared) = &self.shared {
            self.walk(shared, &self.paths[shared].join("assets"), &mut bindings)?;
        }
        for file in ["regen.toml", "identity.toml", "artifact-catalog.json"] {
            if self.paths[&self.source].join(file).try_exists()? {
                bindings.insert(Binding {
                    root: self.source.clone(),
                    path: file.into(),
                });
            }
        }
        bindings.extend(
            self.glossary
                .iter()
                .chain(&self.showcase)
                .chain(&self.case_book)
                .cloned(),
        );
        for root in [&self.projects, &self.formats].into_iter().flatten() {
            self.walk(root, &self.paths[root], &mut bindings)?;
        }
        let catalog = self.paths[&self.source].join("artifact-catalog.json");
        if catalog.try_exists()? {
            let root = self
                .artifacts
                .as_ref()
                .context("artifact-catalog.json requires --artifact-root")?;
            let bytes =
                self.roots[&self.source].capture("artifact-catalog.json", MAX_FILE_BYTES)?;
            for spec in artifact_source_specs(&bytes)? {
                ensure!(
                    regen_core::portable_path(&spec.source),
                    "unsafe artifact source"
                );
                bindings.insert(Binding {
                    root: root.clone(),
                    path: spec.source,
                });
            }
        }
        ensure!(
            bindings.len() <= 4096,
            "development source population exceeds bound"
        );
        Ok(Sources {
            roots: self.roots.clone(),
            bindings: bindings.into_iter().collect(),
        })
    }
    fn walk(&self, root: &str, directory: &Path, bindings: &mut BTreeSet<Binding>) -> Result<()> {
        require_directory(directory)?;
        let mut pending = vec![directory.to_owned()];
        let mut directories = 0;
        while let Some(directory) = pending.pop() {
            directories += 1;
            ensure!(
                directories <= 512 && bindings.len() <= 4096,
                "development source tree exceeds bound"
            );
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                let metadata = fs::symlink_metadata(entry.path())?;
                ensure!(
                    !metadata.file_type().is_symlink(),
                    "development sources cannot contain symlinks"
                );
                if metadata.is_dir() {
                    pending.push(entry.path());
                } else {
                    ensure!(
                        metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
                        "development source is not a bounded regular file"
                    );
                    let path = entry
                        .path()
                        .strip_prefix(&self.paths[root])?
                        .to_str()
                        .context("non-UTF-8 source path")?
                        .replace(std::path::MAIN_SEPARATOR, "/");
                    bindings.insert(Binding {
                        root: root.into(),
                        path,
                    });
                    ensure!(
                        bindings.len() <= 4096,
                        "development source population exceeds bound"
                    );
                }
            }
        }
        Ok(())
    }
    fn render(
        &self,
        captured: &[Captured],
        generation: &str,
        output: &Path,
        cancel: &dyn Cancellation,
    ) -> Result<Product> {
        let snapshot = tempfile::tempdir_in(output)?;
        for root in self.paths.keys() {
            fs::create_dir(snapshot.path().join(root))?;
        }
        for capture in captured {
            if cancel.is_cancelled() {
                return Err(Error::new(
                    regen_core::contracts::Disposition::Cancelled,
                    "documentation_cancelled",
                    "cancelled",
                )
                .into());
            }
            let destination = snapshot
                .path()
                .join(&capture.binding.root)
                .join(&capture.binding.path);
            fs::create_dir_all(destination.parent().context("source parent missing")?)?;
            fs::write(destination, &capture.bytes)?;
        }
        let mut args = self.args.clone();
        args.source = snapshot.path().join(&self.source);
        args.shared_source = self.shared.as_ref().map(|id| snapshot.path().join(id));
        args.artifact_root = self.artifacts.as_ref().map(|id| snapshot.path().join(id));
        let file = |binding: &Binding| snapshot.path().join(&binding.root).join(&binding.path);
        args.glossary = self.glossary.as_ref().map(file);
        args.showcase = self.showcase.as_ref().map(file);
        args.case_book = self.case_book.as_ref().map(file);
        args.atlas_root = self.projects.as_ref().map(|id| snapshot.path().join(id));
        args.example_formats = self.formats.as_ref().map(|id| snapshot.path().join(id));
        // Snapshot custody and generated output are siblings. This preserves the
        // normal loader's outside-source and fresh-destination invariants.
        args.output = output.join("site");
        let rendered = generate(args, cancel)?;
        // The editor reads its bound index and page reports from disk. They
        // are not resources of the site served over loopback.
        let files = rendered
            .products
            .iter()
            .filter(|product| {
                !matches!(
                    product.destination.as_str(),
                    "regen-site.json" | "offline-packet.json"
                ) && !product.destination.starts_with("regen-site-pages/")
            })
            .map(|product| service::File {
                path: format!("site/{}", product.destination),
                bytes: product.artifact.len(),
                sha256: regen_core::sha256(&product.bytes),
                media_type: product.artifact.media_type().into(),
            })
            .collect();
        let report = rendered
            .products
            .iter()
            .find(|p| p.destination == "regen-site.json")
            .context("offline native site report missing")?;
        let index: serde_json::Value = serde_json::from_slice(&report.bytes)?;
        let mut sources = BTreeMap::new();
        let mut physical = BTreeSet::new();
        for resource in index["resources"]
            .as_array()
            .context("native resources missing")?
        {
            let name = resource["logical_name"]
                .as_str()
                .context("native resource logical name missing")?;
            let kind = resource["kind"]
                .as_str()
                .context("native resource kind missing")?;
            let candidate = if kind == "template" {
                Some(Binding {
                    root: self.shared.clone().unwrap_or_else(|| self.source.clone()),
                    path: format!("templates/{name}"),
                })
            } else if kind == "original" {
                match name {
                    "inputs/glossary.json" => self.glossary.clone(),
                    site::CASE_BOOK_INPUT => self.case_book.clone(),
                    "inputs/showcase.json" => self.showcase.clone(),
                    "inputs/identity.toml" => Some(Binding {
                        root: self.source.clone(),
                        path: "identity.toml".into(),
                    }),
                    "inputs/artifact-catalog.json" => Some(Binding {
                        root: self.source.clone(),
                        path: "artifact-catalog.json".into(),
                    }),
                    "source-regen.toml" => Some(Binding {
                        root: self.source.clone(),
                        path: "regen.toml".into(),
                    }),
                    _ => captured
                        .iter()
                        .find(|c| c.binding.path == name && c.binding.root == self.source)
                        .or_else(|| {
                            captured.iter().find(|c| {
                                c.binding.path == name
                                    && Some(&c.binding.root) == self.shared.as_ref()
                            })
                        })
                        .map(|c| c.binding.clone()),
                }
            } else {
                None
            };
            let Some(binding) = candidate else { continue };
            if !captured.iter().any(|c| c.binding == binding) {
                continue;
            }
            let path = self.paths[&binding.root].join(&binding.path);
            if !physical.insert(path) {
                continue;
            }
            let id = resource["artifact"]["id"]
                .as_str()
                .context("native source identity missing")?;
            sources.insert(
                id.to_owned(),
                SourceLocator {
                    root: binding.root,
                    path: binding.path,
                },
            );
        }
        let report_root = &self.args.output;
        let catalog = editor::create(
            &CatalogRequest {
                session_id: &self.session,
                generation,
                live: true,
                report_root,
                report_path: &format!("generations/{generation}/site/regen-site.json"),
                source_roots: &self.paths,
                sources: &sources,
            },
            &regen_core::contracts::Limits::native_documentation(),
        )?;
        Ok(Product {
            inventory: Inventory {
                files,
                entrypoints: vec!["site/index.html".into()],
            },
            editor_catalog: Some(catalog),
        })
    }
}
