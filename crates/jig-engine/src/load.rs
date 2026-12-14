//! Finding and reading jigfiles, and resolving `mod` and `import`.

use jig_model::ast;
use jig_model::{Diagnostic, FileId, SourceMap, Span};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The names a root jigfile may have, in order of preference.
const JIGFILE_NAMES: [&str; 3] = ["jigfile", "Jigfile", ".jigfile"];

/// Search `start` and its ancestors for a jigfile.
pub fn find_jigfile(start: &Path) -> Option<PathBuf> {
    let start = std::path::absolute(start).ok()?;
    let mut dir = if start.is_dir() { start.as_path() } else { start.parent()? };
    loop {
        for name in JIGFILE_NAMES {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        dir = dir.parent()?;
    }
}

/// Turns source text into a syntax tree; `jig_syntax::parse` in production.
pub(crate) type ParseFn = fn(FileId, &str) -> (ast::File, Vec<Diagnostic>);

/// A recipe and where it was defined.
pub(crate) struct RawRecipe {
    pub ast: ast::Recipe,
    /// Directory of the file that defines the recipe: its working directory.
    pub dir: PathBuf,
}

/// A module as written: its own file plus everything it imports.
pub(crate) struct RawModule {
    pub name: String,
    pub path: Vec<String>,
    /// The `mod` item that declared it; `None` for the root.
    pub decl: Option<ast::ModuleDecl>,
    pub file_path: PathBuf,
    pub dir: PathBuf,
    pub settings: Vec<ast::Setting>,
    pub variables: Vec<ast::Variable>,
    pub aliases: Vec<ast::Alias>,
    pub recipes: Vec<RawRecipe>,
    /// Indices of child modules, in declaration order.
    pub children: Vec<usize>,
}

pub(crate) struct Loaded {
    pub sources: SourceMap,
    /// The root module is first.
    pub modules: Vec<RawModule>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Texts that stand in for files on disk: an editor's unsaved documents,
/// keyed by the files' canonical paths.
#[derive(Clone, Debug, Default)]
pub struct Overlay {
    texts: HashMap<PathBuf, String>,
}

impl Overlay {
    pub fn new() -> Overlay {
        Overlay::default()
    }

    /// `text` is read in place of the file at `path`, which need not exist.
    pub fn insert(&mut self, path: &Path, text: String) {
        self.texts.insert(canonical(path), text);
    }

    pub fn remove(&mut self, path: &Path) {
        self.texts.remove(&canonical(path));
    }

    fn get(&self, path: &Path) -> Option<&str> {
        if self.texts.is_empty() {
            return None;
        }
        self.texts.get(&canonical(path)).map(String::as_str)
    }

    /// Whether `path` is a file, on disk or here.
    fn is_file(&self, path: &Path) -> bool {
        self.get(path).is_some() || path.is_file()
    }
}

/// Read the root jigfile and every file it reaches through `mod` and `import`.
pub(crate) fn load(jigfile: &Path, parse: ParseFn, overlay: &Overlay) -> Loaded {
    let mut loader = Loader {
        sources: SourceMap::new(),
        modules: Vec::new(),
        diagnostics: Vec::new(),
        parse,
        overlay,
        active: Vec::new(),
    };
    loader.module(jigfile.to_path_buf(), String::new(), Vec::new(), None);
    Loaded { sources: loader.sources, modules: loader.modules, diagnostics: loader.diagnostics }
}

struct Loader<'a> {
    sources: SourceMap,
    modules: Vec<RawModule>,
    diagnostics: Vec<Diagnostic>,
    parse: ParseFn,
    overlay: &'a Overlay,
    /// Canonical paths of the files currently being loaded, outermost first.
    active: Vec<PathBuf>,
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

impl Loader<'_> {
    /// Read and parse one file. `origin` is the item that asked for it.
    fn read(&mut self, path: &Path, origin: Option<Span>) -> Option<ast::File> {
        let read = match self.overlay.get(path) {
            Some(text) => Ok(text.to_string()),
            None => std::fs::read_to_string(path),
        };
        let text = match read {
            Ok(text) => text,
            Err(e) => {
                let mut diagnostic = Diagnostic::error(format!("could not read `{}`: {e}", path.display()));
                if let Some(span) = origin {
                    diagnostic = diagnostic.with_label(span, "required here");
                }
                self.diagnostics.push(diagnostic);
                return None;
            }
        };
        let file = self.sources.add(path, text);
        let (tree, diagnostics) = (self.parse)(file, self.sources.get(file).text());
        self.diagnostics.extend(diagnostics);
        Some(tree)
    }

    /// True (after reporting it) when loading `path` would never end.
    fn is_cycle(&mut self, path: &Path, what: &str, span: Span) -> bool {
        let target = canonical(path);
        let Some(start) = self.active.iter().position(|p| *p == target) else { return false };
        let mut chain: Vec<String> = self.active[start..].iter().map(|p| format!("`{}`", p.display())).collect();
        chain.push(format!("`{}`", target.display()));
        self.diagnostics.push(
            Diagnostic::error(format!("{what} cycle: `{}` is already being loaded", path.display()))
                .with_label(span, "this leads back to a file that includes it")
                .with_note(format!("the cycle is {}", chain.join(" -> "))),
        );
        true
    }

    fn module(
        &mut self,
        file_path: PathBuf,
        name: String,
        path: Vec<String>,
        decl: Option<ast::ModuleDecl>,
    ) -> Option<usize> {
        let origin = decl.as_ref().map(|d| d.name.span);
        let tree = self.read(&file_path, origin)?;
        let dir = file_path.parent().map(Path::to_path_buf).unwrap_or_default();
        let index = self.modules.len();
        self.modules.push(RawModule {
            name,
            path,
            decl,
            file_path: file_path.clone(),
            dir: dir.clone(),
            settings: Vec::new(),
            variables: Vec::new(),
            aliases: Vec::new(),
            recipes: Vec::new(),
            children: Vec::new(),
        });
        self.active.push(canonical(&file_path));
        self.items(index, tree, &dir);
        self.active.pop();
        Some(index)
    }

    /// Add the items of one file to `module`.
    fn items(&mut self, module: usize, tree: ast::File, dir: &Path) {
        for item in tree.items {
            match item {
                ast::Item::Setting(setting) => self.modules[module].settings.push(setting),
                ast::Item::Variable(variable) => self.modules[module].variables.push(variable),
                ast::Item::Alias(alias) => self.modules[module].aliases.push(alias),
                ast::Item::Recipe(recipe) => {
                    self.modules[module].recipes.push(RawRecipe { ast: recipe, dir: dir.to_path_buf() })
                }
                ast::Item::Module(decl) => {
                    let Some(file_path) = self.resolve_module(&decl, dir) else { continue };
                    if self.is_cycle(&file_path, "module", decl.name.span) {
                        continue;
                    }
                    let mut path = self.modules[module].path.clone();
                    path.push(decl.name.node.clone());
                    if let Some(child) = self.module(file_path, decl.name.node.clone(), path, Some(decl)) {
                        self.modules[module].children.push(child);
                    }
                }
                ast::Item::Import(import) => {
                    let file_path = dir.join(&import.path.node);
                    if !self.overlay.is_file(&file_path) {
                        self.diagnostics.push(
                            Diagnostic::error(format!("imported file `{}` not found", import.path.node))
                                .with_label(import.path.span, "no such file")
                                .with_note(format!("tried `{}`", file_path.display())),
                        );
                        continue;
                    }
                    if self.is_cycle(&file_path, "import", import.path.span) {
                        continue;
                    }
                    let Some(tree) = self.read(&file_path, Some(import.path.span)) else { continue };
                    let import_dir = file_path.parent().map(Path::to_path_buf).unwrap_or_default();
                    self.active.push(canonical(&file_path));
                    self.items(module, tree, &import_dir);
                    self.active.pop();
                }
            }
        }
    }

    /// The file a `mod` item refers to, relative to the declaring file.
    fn resolve_module(&mut self, decl: &ast::ModuleDecl, dir: &Path) -> Option<PathBuf> {
        let name = &decl.name.node;
        let (candidates, span) = match &decl.path {
            Some(path) => {
                let given = dir.join(&path.node);
                // A directory stands for the module file inside it.
                let candidates =
                    if given.is_dir() { vec![given.join("mod.jig"), given.join("jigfile")] } else { vec![given] };
                (candidates, path.span)
            }
            None => (
                vec![dir.join(format!("{name}.jig")), dir.join(name).join("mod.jig"), dir.join(name).join("jigfile")],
                decl.name.span,
            ),
        };
        if let Some(found) = candidates.iter().find(|c| self.overlay.is_file(c)) {
            return Some(found.clone());
        }
        let mut diagnostic =
            Diagnostic::error(format!("module `{name}` not found")).with_label(span, "no file for this module");
        for candidate in &candidates {
            diagnostic = diagnostic.with_note(format!("tried `{}`", candidate.display()));
        }
        if decl.path.is_none() {
            diagnostic = diagnostic.with_help(format!("create `{name}.jig`, or give the file: `mod {name} \"path\"`"));
        }
        self.diagnostics.push(diagnostic);
        None
    }
}
