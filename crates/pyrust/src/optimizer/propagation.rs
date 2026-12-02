// Data-flow propagation passes.

include!("propagation/copy.rs");
include!("propagation/loop_inversion.rs");
include!("propagation/backedge_threading.rs");
include!("propagation/constant_pool.rs");
