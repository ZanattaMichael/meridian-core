//! Meridian's intermediate representation: the document types, the YAML/JSON
//! parser that produces them, and the validation that every later stage relies
//! on having passed.
//!
//! Nothing in this crate panics on malformed input. Every failure is an
//! [`Error`] carrying the source position it was found at, and a parse or
//! validation pass reports every problem it found, not only the first.

mod api;
pub mod composites;
mod condition;
pub mod definitions;
mod error;
pub mod extends;
pub mod functions;
pub mod include;
pub mod inventory;
mod migrate;
mod node;
pub mod params;
mod parse;
pub mod requires;
mod resolve;
mod retarget;
pub mod schema;
mod select;
pub mod shipped;
mod teardown;
mod types;
mod validate;

pub use api::{api_version_name, ApiVersion, Status, Unsupported, VersionTable, API_GROUP};
pub use condition::{prune, Condition, Data};
pub use error::{Error, ErrorList, Position};
pub use meridian_value::{canonical_map, PlacedEscape, Value};
pub use migrate::{migrate, Decisions, MigrateError, Migrated, Step, STEPS};
pub use parse::{
    parse, parse_all, parse_file, parse_file_all, parse_stream, parse_value, Stream,
    COMPOSITE_KIND, DATA_KIND, DEFINITIONS_KIND, INVENTORY_KIND,
};
pub use resolve::{
    check_run_id, resolve, resolve_for, resolve_with, resolved_labels, set_run_id, Removed,
    Resolution, Secrets, RESERVED_DATA_KEY,
};
pub use retarget::{retarget, Moved, Retarget, Retargeted};
pub use select::Selector;
pub use teardown::{
    applied as applied_teardown_document, document as teardown_document,
    is_configuration_management, Kept as TeardownKept, LABEL as TEARDOWN_LABEL,
    TARGETS as TEARDOWN_TARGETS,
};
pub use types::{
    cluster_outputs, Composite, Credential, Definitions, Dependency, Document, Endpoint,
    EndpointSelection, IfMissing, Import, Infrastructure, InfrastructureSpec, Instance, Inventory,
    InventoryEndpoint, InventoryGroup, Kind, Metadata, Notification, Output, Resource, ResourceSet,
    ResourceSetSpec, Secret, TargetHost, API_VERSION_V1, CREDENTIAL_FROM_AMBIENT,
    ENDPOINT_FROM_INFRASTRUCTURE, ENDPOINT_TYPE_CLOUD, ENDPOINT_TYPE_CLUSTER, ENDPOINT_TYPE_HYPERV,
    ENDPOINT_TYPE_VCENTER, IMPORT_FROM_ARTIFACT, IMPORT_FROM_OUTPUT, NOTIFY_ON_CHANGED,
    TARGET_HOST_FROM_INFRASTRUCTURE, TARGET_HOST_FROM_INLINE,
};
pub use validate::{
    endpoint_credential_types, endpoint_takes_server, is_document_name, is_run_name, load,
    load_with, secret_reference, validate, Bundle, CLOUD_CREDENTIAL_TYPES,
    CLUSTER_CREDENTIAL_TYPES, ENDPOINT_TYPES, HOST_CREDENTIAL_TYPES, HYPERV_CREDENTIAL_TYPES,
    MAX_DOCUMENT_NAME, VCENTER_CREDENTIAL_TYPES,
};
