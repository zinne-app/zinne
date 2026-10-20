/// What kind of thing an import could not carry over exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReportKind {
    UnsupportedAuth,
    UnsupportedScriptCall,
    MissingFile,
    /// A file `src` that is absolute or climbs out of the collection.
    UnsafeFilePath,
    MultipleFiles,
    UnknownDynamicVariable,
    GraphQlBody,
    DisabledScript,
    ScopedVariable,
    VariableConflict,
    DisabledVariable,
    DuplicateVariable,
    ExamplesDropped,
    LiteralCredential,
    UnsupportedSetting,
    SecretMoved,
    RenamedEnvironment,
}

impl ReportKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::UnsupportedAuth => "Unsupported auth",
            Self::UnsupportedScriptCall => "Unsupported script call",
            Self::MissingFile => "Missing file",
            Self::UnsafeFilePath => "File outside the collection",
            Self::MultipleFiles => "Multiple files",
            Self::UnknownDynamicVariable => "Unknown dynamic variable",
            Self::GraphQlBody => "GraphQL body",
            Self::DisabledScript => "Disabled script",
            Self::ScopedVariable => "Scoped variable",
            Self::VariableConflict => "Variable conflict",
            Self::DisabledVariable => "Disabled variable",
            Self::DuplicateVariable => "Duplicate variable",
            Self::ExamplesDropped => "Examples dropped",
            Self::LiteralCredential => "Literal credential",
            Self::UnsupportedSetting => "Unsupported setting",
            Self::SecretMoved => "Secret moved",
            Self::RenamedEnvironment => "Renamed environment",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportItem {
    pub kind: ReportKind,
    /// `Folder / Sub / Request`, or `environment <name>`.
    pub item: Option<String>,
    pub message: String,
    /// For an entry about a request: its index in `PmCollection::requests()`.
    pub request: Option<usize>,
}
