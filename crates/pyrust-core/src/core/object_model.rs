//! Cohesive Python value/object representation.
//!
//! `Value`, its NaN-box storage, containers, keys, user functions and classes
//! are deliberately kept in one module: their representation-level helpers
//! are mutually recursive and splitting them would expose unsafe layout
//! details as a pseudo-public API.  Dependencies on the surrounding domains
//! are explicit here.

use std::alloc::{Layout, dealloc, realloc};
use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use indexmap::{IndexMap, IndexSet};
use num_bigint::BigInt;
use num_traits::{FromPrimitive, ToPrimitive, Zero};
use rustc_hash::FxBuildHasher;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::cycle_guards::{EqGuard, ReprGuard};
use crate::environment::{EnvRef, Environment, NameSet};
use crate::errors::{PyError, Result};
use crate::gc_registry::{
    GC_PERMANENT_GENERATION, GcKind, GcLink, GcOwnedLink, GcTracked, gc_generation_payloads,
    gc_note_untracked_alloc, gc_track, gc_untrack,
};
use crate::gc_traverse::{GcNodeRef, GcTraverse, GcVisitor};
use crate::numeric_ops::bigint_float_eq;
use crate::object_identity::{ObjectIdentity, next_obj_id};
use crate::pool::{
    alloc_or_handle, pool_b_alloc, pool_b_dealloc, pool_dict_recycle, pool_dict_take,
    pool_opaque_alloc, pool_opaque_dealloc,
};

include!("dict_probe_index.rs");
include!("set_probe_index.rs");
include!("prelude.rs");
include!("int_string_limits.rs");
include!("keys.rs");
include!("functions.rs");
include!("classes.rs");
include!("instance_attrs.rs");
include!("nanbox_strings.rs");
include!("nanbox_pointers.rs");
include!("builtin_types.rs");
include!("generator_cell.rs");
include!("containers.rs");
include!("value_model.rs");
include!("value_constructors.rs");
include!("value_access.rs");
include!("value_containers.rs");
include!("value_conversion.rs");
include!("value_lifecycle.rs");
include!("gc_edges.rs");
include!("gc_links.rs");
include!("value_equality.rs");
include!("value_helpers.rs");
include!("weak_value_cache.rs");
include!("weakref_support.rs");
include!("finalizer_support.rs");
include!("tests/mod.rs");
