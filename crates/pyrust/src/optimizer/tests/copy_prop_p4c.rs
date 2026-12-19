use super::*;
use crate::bytecode::{
    CallExArgsDesc, CallMethodExpandedDesc, CallMethodKwDesc, CallSuperMethodDesc, MakeClassDesc,
    MatchClassPositionalDesc, NO_CLASS_LOCAL, NO_KWARGS,
};
use crate::optimizer::propagation::pass_copy_prop_tracked;

#[test]
fn copy_prop_p4c_substitutes_call_method_obj_only() {
    let mut descs = Vec::new();
    // Move(r5, r1) aliases receiver; Move(r6, r2) aliases args_base (must NOT be substituted).
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 8,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            nargs: 2,
        },
        Insn::Return(8),
    ];
    let out = pass_copy_prop(insns, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(
        out[2],
        Insn::CallMethod {
            dst: 8,
            obj: 1,
            name_idx: 0,
            args_base: 6,
            nargs: 2,
        },
        "CallMethod must substitute obj but keep args_base untouched"
    );
}

#[test]
fn copy_prop_p4c_substitutes_call_method_kw_obj_only() {
    let mut descs = Vec::new();
    let d0 = push_desc(
        &mut descs,
        InsnDesc::CallMethodKw(CallMethodKwDesc {
            dst: 9,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            total: 2,
            nkw: 1,
            kwnames_idx: 0,
        }),
    );
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethodKw(d0),
        Insn::Return(9),
    ];
    let out = pass_copy_prop(insns, &mut descs, 3, &mut BytecodeCtx::new());
    let Insn::CallMethodKw(new_idx) = out[2] else {
        panic!("expected CallMethodKw, got {:?}", out[2]);
    };
    assert_ne!(new_idx, d0, "copy-on-write must push a fresh descriptor");
    assert_eq!(
        *descs[new_idx as usize].as_call_method_kw(),
        CallMethodKwDesc {
            dst: 9,
            obj: 1,
            name_idx: 0,
            args_base: 6,
            total: 2,
            nkw: 1,
            kwnames_idx: 0,
        }
    );
    // Original descriptor stays untouched.
    assert_eq!(descs[d0 as usize].as_call_method_kw().obj, 5);
}

#[test]
fn copy_prop_p4c_substitutes_call_method_expanded() {
    let mut descs = Vec::new();
    let d0 = push_desc(
        &mut descs,
        InsnDesc::CallMethodExpanded(CallMethodExpandedDesc {
            dst: 10,
            obj: 5,
            name_idx: 0,
            pos_list: 6,
            kw_dict: 7,
        }),
    );
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::Move(7, 3),
        Insn::CallMethodExpanded(d0),
        Insn::Return(10),
    ];
    let out = pass_copy_prop(insns, &mut descs, 4, &mut BytecodeCtx::new());
    let Insn::CallMethodExpanded(new_idx) = out[3] else {
        panic!("expected CallMethodExpanded, got {:?}", out[3]);
    };
    assert_ne!(new_idx, d0);
    assert_eq!(
        *descs[new_idx as usize].as_call_method_expanded(),
        CallMethodExpandedDesc {
            dst: 10,
            obj: 1,
            name_idx: 0,
            pos_list: 2,
            kw_dict: 3,
        }
    );
}

#[test]
fn copy_prop_p4c_substitutes_call_super_method_func_and_recv_only() {
    let mut descs = Vec::new();
    let d0 = push_desc(
        &mut descs,
        InsnDesc::CallSuperMethod(CallSuperMethodDesc {
            dst: 11,
            func: 5,
            recv: 6,
            args_base: 7,
            nargs: 2,
            name_idx: 0,
            fused_super_name_idx: None,
        }),
    );
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::Move(7, 3),
        Insn::CallSuperMethod(d0),
        Insn::Return(11),
    ];
    let out = pass_copy_prop(insns, &mut descs, 4, &mut BytecodeCtx::new());
    let Insn::CallSuperMethod(new_idx) = out[3] else {
        panic!("expected CallSuperMethod, got {:?}", out[3]);
    };
    assert_ne!(new_idx, d0);
    assert_eq!(
        *descs[new_idx as usize].as_call_super_method(),
        CallSuperMethodDesc {
            dst: 11,
            func: 1,
            recv: 2,
            args_base: 7,
            nargs: 2,
            name_idx: 0,
            fused_super_name_idx: None,
        }
    );
}

#[test]
fn copy_prop_p4c_substitutes_call_special_for_with_method_only() {
    let mut descs = Vec::new();
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallSpecialForWith {
            func: 5,
            method: 6,
            argc: 0,
        },
        Insn::Return(5),
    ];
    let out = pass_copy_prop(insns, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(
        out[2],
        Insn::CallSpecialForWith {
            func: 5,
            method: 2,
            argc: 0,
        },
        "CallSpecialForWith must substitute method only and keep func untouched"
    );
}

#[test]
fn copy_prop_p4c_substitutes_call_ex_args_and_preserves_sentinels() {
    let mut descs = Vec::new();
    let d_both = push_desc(
        &mut descs,
        InsnDesc::CallExArgs(CallExArgsDesc {
            func: 5,
            npos: 1,
            nkw: 0,
            kwnames_idx: 0,
            args_splat: 7,
            kwargs: 8,
        }),
    );
    let d_sentinels = push_desc(
        &mut descs,
        InsnDesc::CallExArgs(CallExArgsDesc {
            func: 5,
            npos: 1,
            nkw: 0,
            kwnames_idx: 0,
            args_splat: NO_ARGS_SPLAT,
            kwargs: NO_KWARGS,
        }),
    );
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(7, 2),
        Insn::Move(8, 3),
        Insn::CallExArgs(d_both),
        Insn::CallExArgs(d_sentinels),
        Insn::Return(5),
    ];
    let out = pass_copy_prop(insns, &mut descs, 0, &mut BytecodeCtx::new());
    let Insn::CallExArgs(new_both) = out[3] else {
        panic!("expected CallExArgs, got {:?}", out[3]);
    };
    assert_eq!(
        *descs[new_both as usize].as_call_ex_args(),
        CallExArgsDesc {
            func: 5,
            npos: 1,
            nkw: 0,
            kwnames_idx: 0,
            args_splat: 2,
            kwargs: 3,
        }
    );
    // Sentinel-only CallExArgs must stay unchanged and reuse its original DescIdx.
    assert_eq!(out[4], Insn::CallExArgs(d_sentinels));
}

#[test]
fn copy_prop_p4c_substitutes_yield_format_slice_match_alias_and_cold_ops() {
    let mut descs = Vec::new();
    let d_mc = push_desc(
        &mut descs,
        InsnDesc::MatchClassPositional(MatchClassPositionalDesc {
            dst_base: 20,
            subj: 5,
            cls: 6,
            n: 1,
            nkw: 0,
            kwnames_idx: 0,
        }),
    );
    let d_class = push_desc(
        &mut descs,
        InsnDesc::MakeClass(MakeClassDesc {
            dst: 25,
            proto_idx: 0,
            bases_base: 7,
            bases_n: 1,
            name_idx: 0,
            kwarg_base: 8,
            kwarg_n: 0,
            meta_reg: 9,
        }),
    );
    let d_class_no_meta = push_desc(
        &mut descs,
        InsnDesc::MakeClass(MakeClassDesc {
            dst: 26,
            proto_idx: 0,
            bases_base: 7,
            bases_n: 1,
            name_idx: 0,
            kwarg_base: 8,
            kwarg_n: 0,
            meta_reg: NO_METACLASS,
        }),
    );

    // Use num_locals = 0 so re-entrant opcodes don't evict the temp aliases
    // while testing every single newly supported straight-line opcode.
    let insns = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::Move(7, 3),
        Insn::Move(9, 4),
        Insn::Yield { src: 5, dst: 12 },
        Insn::FormatValue(13, 5),
        Insn::FormatValueSpec(14, 5, 6),
        Insn::GetSlice(15, 5, 7),
        Insn::MatchSeqExcluded(16, 5),
        Insn::MatchMapping(17, 6),
        Insn::MatchClassPositional(d_mc),
        Insn::MakeTypeAlias(18, 0, 5, 6),
        Insn::MakeClass(d_class),
        Insn::MakeClass(d_class_no_meta),
        Insn::ImportStar(5),
        Insn::LoadExcTraceback(19, 6),
        Insn::PushExcContext(5),
        Insn::Return(19),
    ];

    let out = pass_copy_prop(insns, &mut descs, 0, &mut BytecodeCtx::new());
    assert_eq!(out[4], Insn::Yield { src: 1, dst: 12 });
    assert_eq!(out[5], Insn::FormatValue(13, 1));
    assert_eq!(out[6], Insn::FormatValueSpec(14, 1, 2));
    assert_eq!(
        out[7],
        Insn::GetSlice(15, 1, 7),
        "GetSlice must substitute obj only and keep slice-bounds base window"
    );
    assert_eq!(out[8], Insn::MatchSeqExcluded(16, 1));
    assert_eq!(out[9], Insn::MatchMapping(17, 2));
    let Insn::MatchClassPositional(new_mc) = out[10] else {
        panic!("expected MatchClassPositional");
    };
    assert_eq!(
        *descs[new_mc as usize].as_match_class_positional(),
        MatchClassPositionalDesc {
            dst_base: 20,
            subj: 1,
            cls: 2,
            n: 1,
            nkw: 0,
            kwnames_idx: 0,
        }
    );
    assert_eq!(out[11], Insn::MakeTypeAlias(18, 0, 1, 2));
    let Insn::MakeClass(new_class) = out[12] else {
        panic!("expected MakeClass");
    };
    assert_eq!(
        *descs[new_class as usize].as_make_class(),
        MakeClassDesc {
            dst: 25,
            proto_idx: 0,
            bases_base: 7,
            bases_n: 1,
            name_idx: 0,
            kwarg_base: 8,
            kwarg_n: 0,
            meta_reg: 4,
        }
    );
    assert_eq!(
        out[13],
        Insn::MakeClass(d_class_no_meta),
        "MakeClass with NO_METACLASS must keep its descriptor untouched"
    );
    assert_eq!(out[14], Insn::ImportStar(1));
    assert_eq!(out[15], Insn::LoadExcTraceback(19, 2));
    assert_eq!(out[16], Insn::PushExcContext(1));
}

#[test]
fn copy_prop_p4c_shared_descriptor_does_not_corrupt_sibling() {
    let mut descs = Vec::new();
    let shared_kw = push_desc(
        &mut descs,
        InsnDesc::CallMethodKw(CallMethodKwDesc {
            dst: 9,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            total: 1,
            nkw: 1,
            kwnames_idx: 0,
        }),
    );
    let shared_super = push_desc(
        &mut descs,
        InsnDesc::CallSuperMethod(CallSuperMethodDesc {
            dst: 10,
            func: 5,
            recv: 6,
            args_base: 7,
            nargs: 0,
            name_idx: 0,
            fused_super_name_idx: None,
        }),
    );

    // Block 1 (pc 0..=4): r5 -> r1, r6 -> r2, jumps over Block 2.
    // Block 2 (pc 5..=8): jump target with DIFFERENT copy map (r5 -> r3, r6 unchanged).
    let insns = vec![
        Insn::JumpIfFalse(0, 4),             // [0] -> [5]
        Insn::Move(5, 1),                    // [1]
        Insn::Move(6, 2),                    // [2]
        Insn::CallMethodKw(shared_kw),       // [3] should see obj=1
        Insn::CallSuperMethod(shared_super), // [4] should see func=1, recv=2
        Insn::Move(5, 3),                    // [5] jump target (copies cleared)
        Insn::CallMethodKw(shared_kw),       // [6] should see obj=3 (NOT 1!)
        Insn::CallSuperMethod(shared_super), // [7] should see func=3, recv=6 (NOT 2!)
        Insn::Return(10),                    // [8]
    ];

    let out = pass_copy_prop(insns, &mut descs, 0, &mut BytecodeCtx::new());

    let Insn::CallMethodKw(kw_b1) = out[3] else {
        panic!("expected CallMethodKw at [3]");
    };
    let Insn::CallMethodKw(kw_b2) = out[6] else {
        panic!("expected CallMethodKw at [6]");
    };
    assert_ne!(kw_b1, kw_b2, "branches must not alias mutated descriptors");
    assert_eq!(descs[kw_b1 as usize].as_call_method_kw().obj, 1);
    assert_eq!(descs[kw_b2 as usize].as_call_method_kw().obj, 3);
    assert_eq!(descs[shared_kw as usize].as_call_method_kw().obj, 5);

    let Insn::CallSuperMethod(sup_b1) = out[4] else {
        panic!("expected CallSuperMethod at [4]");
    };
    let Insn::CallSuperMethod(sup_b2) = out[7] else {
        panic!("expected CallSuperMethod at [7]");
    };
    assert_ne!(sup_b1, sup_b2);
    let d1 = descs[sup_b1 as usize].as_call_super_method();
    let d2 = descs[sup_b2 as usize].as_call_super_method();
    assert_eq!((d1.func, d1.recv), (1, 2));
    assert_eq!((d2.func, d2.recv), (3, 6));
    let orig = descs[shared_super as usize].as_call_super_method();
    assert_eq!((orig.func, orig.recv), (5, 6));
}

#[test]
fn copy_prop_p4c_respects_clobber_redef_jump_target_and_named_local_barriers() {
    let mut descs = Vec::new();

    // (1) Redefining the source kills the copy before CallMethod / FormatValue / Yield.
    let insns_redef = vec![
        Insn::Move(5, 1),
        Insn::LoadNone(1), // kills 5 -> 1
        Insn::CallMethod {
            dst: 6,
            obj: 5,
            name_idx: 0,
            args_base: 7,
            nargs: 0,
        },
        Insn::FormatValue(8, 5),
        Insn::Yield { src: 5, dst: 9 },
        Insn::Return(9),
    ];
    let out_redef = pass_copy_prop(insns_redef, &mut descs, 0, &mut BytecodeCtx::new());
    assert!(matches!(out_redef[2], Insn::CallMethod { obj: 5, .. }));
    assert_eq!(out_redef[3], Insn::FormatValue(8, 5));
    assert_eq!(out_redef[4], Insn::Yield { src: 5, dst: 9 });

    // (2) Jump target invalidates copies before newly supported opcodes.
    let insns_jmp = vec![
        Insn::Move(5, 1),
        Insn::JumpIfFalse(0, 0), // target = [2]
        Insn::GetSlice(6, 5, 7),
        Insn::Return(6),
    ];
    let out_jmp = pass_copy_prop(insns_jmp, &mut descs, 0, &mut BytecodeCtx::new());
    assert_eq!(out_jmp[2], Insn::GetSlice(6, 5, 7));

    // (3) Named-local copies are invalidated across Yield / CallMethod, while
    // temp-to-temp copies survive.
    let insns_barrier = vec![
        Insn::Move(0, 1),               // named local 0 -> named local 1 (num_locals = 3)
        Insn::Move(5, 4),               // temp 5 -> temp 4
        Insn::Yield { src: 0, dst: 6 }, // substitutes src: 0 -> 1, then evicts named-local copies
        Insn::FormatValue(7, 0),        // MUST remain 0 (not 1)
        Insn::FormatValue(8, 5),        // temp copy 5 -> 4 survives!
        Insn::Return(8),
    ];
    let out_barrier = pass_copy_prop(insns_barrier, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(out_barrier[2], Insn::Yield { src: 1, dst: 6 });
    assert_eq!(out_barrier[3], Insn::FormatValue(7, 0));
    assert_eq!(out_barrier[4], Insn::FormatValue(8, 4));

    // (4) Yield dst write kills any alias reading or writing dst.
    let insns_yield_dst = vec![
        Insn::Move(6, 5),
        Insn::Yield { src: 4, dst: 5 }, // writes r5 -> must kill 6 -> 5
        Insn::FormatValue(7, 6),        // must stay 6 (NOT 5!)
        Insn::Return(7),
    ];
    let out_yield_dst = pass_copy_prop(insns_yield_dst, &mut descs, 0, &mut BytecodeCtx::new());
    assert_eq!(out_yield_dst[2], Insn::FormatValue(7, 6));

    // (5) Class-namespace opcodes and YieldFrom.sent_reg stay un-substituted.
    let insns_exclusions = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::LoadClassName(7, 5, 0),
        Insn::LoadClassName(8, NO_CLASS_LOCAL, 0),
        Insn::RecordClassStore(5),
        Insn::RecordClassDel(5),
        Insn::YieldFrom {
            iter_reg: 5,
            sent_reg: 6,
            result_reg: 9,
        },
        Insn::Return(9),
    ];
    let out_excl = pass_copy_prop(insns_exclusions, &mut descs, 0, &mut BytecodeCtx::new());
    assert_eq!(out_excl[2], Insn::LoadClassName(7, 5, 0));
    assert_eq!(out_excl[3], Insn::LoadClassName(8, NO_CLASS_LOCAL, 0));
    assert_eq!(out_excl[4], Insn::RecordClassStore(5));
    assert_eq!(out_excl[5], Insn::RecordClassDel(5));
    assert_eq!(
        out_excl[6],
        Insn::YieldFrom {
            iter_reg: 1,
            sent_reg: 6,
            result_reg: 9,
        }
    );
}

#[test]
fn copy_prop_p4c_end_to_end_pipeline_validates_target_constructs() {
    let src = r#"
def method_chain(xs):
    alias = xs
    alias.append(1)
    return alias.count(1)

def format_vals(v, w):
    a = v
    b = w
    return f"{a}" + f"{a:{b}.2f}"

def slice_alias(seq, i, j):
    s = seq
    return s[i:j:1]

def gen_alias(x):
    y = x
    z = yield y
    return z

def match_alias(obj):
    s = obj
    match s:
        case {"k": v}:
            return v
        case [a, b]:
            return a + b
        case _:
            return None

class Base:
    def f(self, x):
        return x + 1

class Child(Base):
    def f(self, x):
        return super().f(x)

type MyAlias[T] = list[T]
"#;
    // `optimize` runs `validate_bytecode_invariants` in debug builds on every nested FnCode.
    let optimized = optimize(compile_fn(src));
    assert!(!optimized.insns.is_empty());
}

#[test]
fn copy_prop_g6_substitutes_1arg_call_method_args_base_and_preserves_multi_arg() {
    let mut descs = Vec::new();
    // 1-arg CallMethod: both `obj` and `args_base` are single standalone reads.
    let insns_1arg = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            nargs: 1,
        },
        Insn::Return(7),
    ];
    let out_1arg = pass_copy_prop(insns_1arg, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(
        out_1arg[2],
        Insn::CallMethod {
            dst: 7,
            obj: 1,
            name_idx: 0,
            args_base: 2,
            nargs: 1,
        },
        "1-arg CallMethod must copy-propagate both obj and args_base"
    );

    // 0-arg CallMethod: `args_base` is unused and must stay untouched.
    let insns_0arg = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            nargs: 0,
        },
        Insn::Return(7),
    ];
    let out_0arg = pass_copy_prop(insns_0arg, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(
        out_0arg[2],
        Insn::CallMethod {
            dst: 7,
            obj: 1,
            name_idx: 0,
            args_base: 6,
            nargs: 0,
        },
        "0-arg CallMethod must leave args_base untouched"
    );

    // 3-arg CallMethod: contiguous window `args_base..args_base+3` must stay untouched.
    let insns_3arg = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 10,
            obj: 5,
            name_idx: 0,
            args_base: 6,
            nargs: 3,
        },
        Insn::Return(10),
    ];
    let out_3arg = pass_copy_prop(insns_3arg, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(
        out_3arg[2],
        Insn::CallMethod {
            dst: 10,
            obj: 1,
            name_idx: 0,
            args_base: 6,
            nargs: 3,
        },
        "multi-arg CallMethod must keep args_base untouched"
    );
}

#[test]
fn copy_prop_g6_1arg_call_method_aliasing_and_kill_barriers() {
    let mut descs = Vec::new();
    // Aliasing: `x = o.f(x)` (`dst == canonical args_base`) and `xs.append(xs)` (`obj == args_base`).
    let insns_alias = vec![
        Insn::Move(4, 1), // r4 -> r1 (`x`)
        Insn::CallMethod {
            dst: 1, // writes `x`, must kill r4 -> r1 AFTER substituting args_base=1
            obj: 0,
            name_idx: 0,
            args_base: 4,
            nargs: 1,
        },
        // After CallMethod overwrites r1, r4 must NOT substitute to r1.
        Insn::CallMethod {
            dst: 5,
            obj: 0,
            name_idx: 0,
            args_base: 4,
            nargs: 1,
        },
        Insn::Return(5),
    ];
    let out_alias = pass_copy_prop(insns_alias, &mut descs, 2, &mut BytecodeCtx::new());
    assert_eq!(
        out_alias[1],
        Insn::CallMethod {
            dst: 1,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 1,
        }
    );
    assert_eq!(
        out_alias[2],
        Insn::CallMethod {
            dst: 5,
            obj: 0,
            name_idx: 0,
            args_base: 4,
            nargs: 1,
        },
        "dst write in CallMethod must kill stale alias before subsequent 1-arg CallMethod"
    );

    // Self-receiver argument aliasing: `xs.append(xs)` (`obj == args_base`).
    let insns_self = vec![
        Insn::Move(3, 0),
        Insn::CallMethod {
            dst: 4,
            obj: 0,
            name_idx: 0,
            args_base: 3,
            nargs: 1,
        },
        Insn::Return(4),
    ];
    let out_self = pass_copy_prop(insns_self, &mut descs, 1, &mut BytecodeCtx::new());
    assert_eq!(
        out_self[1],
        Insn::CallMethod {
            dst: 4,
            obj: 0,
            name_idx: 0,
            args_base: 0,
            nargs: 1,
        }
    );

    // Redefining the source kills the 1-arg copy before CallMethod.
    let insns_redef = vec![
        Insn::Move(5, 1),
        Insn::LoadNone(1),
        Insn::CallMethod {
            dst: 6,
            obj: 0,
            name_idx: 0,
            args_base: 5,
            nargs: 1,
        },
        Insn::Return(6),
    ];
    let out_redef = pass_copy_prop(insns_redef, &mut descs, 2, &mut BytecodeCtx::new());
    assert!(matches!(
        out_redef[2],
        Insn::CallMethod {
            args_base: 5,
            nargs: 1,
            ..
        }
    ));
}

#[test]
fn copy_prop_g6_eliminates_1arg_call_method_staging_moves_end_to_end() {
    let src = r#"
def meth_chain(o, n):
    total = 0
    for i in range(n):
        total = o.step(total)
        total = o.bump(i)
    return total

def self_alias(xs):
    xs.append(xs)
    return xs

def multi_arg(o, a, b, c):
    return o.three(a, b, c)
"#;
    let optimized = optimize(compile_fn(src));
    let meth_chain = optimized
        .fn_protos
        .iter()
        .find(|p| p.name.as_ref() == "meth_chain")
        .expect("meth_chain proto");
    let call_methods: Vec<_> = meth_chain
        .code
        .insns
        .iter()
        .enumerate()
        .filter_map(|(pc, insn)| match *insn {
            Insn::CallMethod {
                args_base,
                nargs: 1,
                ..
            } => Some((pc, args_base)),
            _ => None,
        })
        .collect();
    assert_eq!(
        call_methods.len(),
        2,
        "expected two 1-arg CallMethod sites in meth_chain, got {:?}",
        meth_chain.code.insns
    );
    assert!(
        !meth_chain
            .code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Move(..))),
        "expected all redundant staging Moves in meth_chain to be eliminated; insns={:?}",
        meth_chain.code.insns
    );
    for (pc, args_base) in call_methods {
        assert!(
            args_base < meth_chain.code.num_locals,
            "expected 1-arg CallMethod at pc {pc} to read local directly without temp staging Move; insns={:?}",
            meth_chain.code.insns
        );
    }
}

#[test]
fn copy_prop_h3_elides_contiguous_2arg_and_3arg_call_method_staging_moves() {
    let mut descs = Vec::new();
    // 2-arg contiguous staging run: Move(5, 1); Move(6, 2); CallMethod(args_base=5, nargs=2).
    let insns_2arg = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(7),
    ];
    let (out_2arg, changed_2arg) =
        pass_copy_prop_tracked(insns_2arg, &mut descs, 3, &mut BytecodeCtx::new());
    assert!(changed_2arg, "2-arg contiguous rewrite must report changed");
    assert_eq!(out_2arg[0], Insn::Move(5, 5));
    assert_eq!(out_2arg[1], Insn::Move(6, 6));
    assert_eq!(
        out_2arg[2],
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        }
    );

    // 3-arg contiguous staging run: Move(6, 1); Move(7, 2); Move(8, 3); CallMethod(args_base=6, nargs=3).
    let insns_3arg = vec![
        Insn::Move(6, 1),
        Insn::Move(7, 2),
        Insn::Move(8, 3),
        Insn::CallMethod {
            dst: 9,
            obj: 0,
            name_idx: 0,
            args_base: 6,
            nargs: 3,
        },
        Insn::Return(9),
    ];
    let (out_3arg, changed_3arg) =
        pass_copy_prop_tracked(insns_3arg, &mut descs, 4, &mut BytecodeCtx::new());
    assert!(changed_3arg, "3-arg contiguous rewrite must report changed");
    assert_eq!(out_3arg[0], Insn::Move(6, 6));
    assert_eq!(out_3arg[1], Insn::Move(7, 7));
    assert_eq!(out_3arg[2], Insn::Move(8, 8));
    assert_eq!(
        out_3arg[3],
        Insn::CallMethod {
            dst: 9,
            obj: 0,
            name_idx: 0,
            args_base: 1,
            nargs: 3,
        }
    );

    // Safe aliasing:
    // (a) `dst == args_base` kills the staging temp at CallMethod itself, so `Return(5)` reads the
    //     call result (not the staging move) and elision is valid.
    // (b) `obj == 5` gets substituted to `new_obj = 1` (not in `[5..7)`), so `o.m(o, i)` elides too.
    let insns_alias = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 5,
            obj: 5,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(5),
    ];
    let (out_alias, changed_alias) =
        pass_copy_prop_tracked(insns_alias, &mut descs, 3, &mut BytecodeCtx::new());
    assert!(changed_alias);
    assert_eq!(out_alias[0], Insn::Move(5, 5));
    assert_eq!(out_alias[1], Insn::Move(6, 6));
    assert_eq!(
        out_alias[2],
        Insn::CallMethod {
            dst: 5,
            obj: 1,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        }
    );

    // Jump target at the START of the staging run (pc 1) is NOT interior -> elision allowed.
    let insns_start_target = vec![
        Insn::JumpIfFalse(0, 0), // targets pc 1
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(7),
    ];
    let (out_start_target, _) =
        pass_copy_prop_tracked(insns_start_target, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(out_start_target[1], Insn::Move(5, 5));
    assert_eq!(out_start_target[2], Insn::Move(6, 6));
    assert_eq!(
        out_start_target[3],
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 1,
            nargs: 2,
        }
    );
}

#[test]
fn copy_prop_h3_rejects_non_contiguous_interior_jump_overlap_locals_and_live_out() {
    let mut descs = Vec::new();

    // (1) Non-contiguous source registers: reversed `(r2, r1)` and gapped `(r1, r3)`.
    for (s0, s1) in [(2, 1), (1, 3)] {
        let insns = vec![
            Insn::Move(5, s0),
            Insn::Move(6, s1),
            Insn::CallMethod {
                dst: 7,
                obj: 4,
                name_idx: 0,
                args_base: 5,
                nargs: 2,
            },
            Insn::Return(7),
        ];
        let out = pass_copy_prop(insns.clone(), &mut descs, 4, &mut BytecodeCtx::new());
        assert_eq!(out, insns, "non-contiguous ({s0}, {s1}) must be rejected");
    }

    // (2) Interior jump target on second staging move (pc 2) and on CallMethod itself (pc 3).
    let insns_mid_target = vec![
        Insn::JumpIfFalse(0, 1), // targets pc 2 (Move(6, 2))
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(7),
    ];
    let out_mid = pass_copy_prop(
        insns_mid_target.clone(),
        &mut descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_mid, insns_mid_target,
        "interior jump target on Move(6, 2) must reject multi-arg elision"
    );

    let insns_call_target = vec![
        Insn::JumpIfFalse(0, 2), // targets pc 3 (CallMethod)
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(7),
    ];
    let out_call_tgt = pass_copy_prop(
        insns_call_target.clone(),
        &mut descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_call_tgt, insns_call_target,
        "jump target on CallMethod must reject multi-arg elision"
    );

    // (3) Overlapping `[src0..src0+nargs)` and `[args_base..args_base+nargs)`:
    //     Move(5, 6); Move(6, 7) has src=[6, 8) overlapping dst=[5, 7).
    let insns_overlap_down = vec![
        Insn::Move(5, 6),
        Insn::Move(6, 7),
        Insn::CallMethod {
            dst: 8,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(8),
    ];
    let out_overlap_down = pass_copy_prop(
        insns_overlap_down.clone(),
        &mut descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_overlap_down, insns_overlap_down,
        "overlapping downward src/dst range must be rejected"
    );

    // Upward overlap: Move(6, 5); Move(7, 6) — copy-prop substitutes Move(7, 6) -> Move(7, 5),
    // which is also rejected (must keep args_base=6 and both moves alive).
    let insns_overlap_up = vec![
        Insn::Move(6, 5),
        Insn::Move(7, 6),
        Insn::CallMethod {
            dst: 8,
            obj: 4,
            name_idx: 0,
            args_base: 6,
            nargs: 2,
        },
        Insn::Return(8),
    ];
    let out_overlap_up = pass_copy_prop(insns_overlap_up, &mut descs, 3, &mut BytecodeCtx::new());
    assert_eq!(out_overlap_up[0], Insn::Move(6, 5));
    assert_eq!(out_overlap_up[1], Insn::Move(7, 5));
    assert_eq!(
        out_overlap_up[2],
        Insn::CallMethod {
            dst: 8,
            obj: 4,
            name_idx: 0,
            args_base: 6,
            nargs: 2,
        },
        "overlapping upward src/dst range must keep args_base untouched"
    );

    // (4) Destination registers `< num_locals` (user locals, not staging temps) must be rejected.
    let insns_local_dst = vec![
        Insn::Move(2, 0),
        Insn::Move(3, 1),
        Insn::CallMethod {
            dst: 5,
            obj: 4,
            name_idx: 0,
            args_base: 2,
            nargs: 2,
        },
        Insn::Return(5),
    ];
    let out_local_dst = pass_copy_prop(
        insns_local_dst.clone(),
        &mut descs,
        4,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_local_dst, insns_local_dst,
        "staging destinations below num_locals must be rejected"
    );

    // (5) Live-out staging temp in the same block (r6 read after CallMethod) must reject
    //     ALL-OR-NOTHING so neither Move(5, 1) nor Move(6, 2) is elided.
    let insns_live_out = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::Return(6),
    ];
    let out_live_out = pass_copy_prop(
        insns_live_out.clone(),
        &mut descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_live_out, insns_live_out,
        "live-out staging temp in same block must reject multi-arg elision all-or-nothing"
    );

    // (6) Escaping staging temp across block boundary must reject all-or-nothing.
    let insns_escaping = vec![
        Insn::Move(5, 1),
        Insn::Move(6, 2),
        Insn::CallMethod {
            dst: 7,
            obj: 4,
            name_idx: 0,
            args_base: 5,
            nargs: 2,
        },
        Insn::JumpIfFalse(7, 0), // target = pc 4
        Insn::Return(5),         // reads r5 without defining it in block starting at pc 4
    ];
    let out_escaping = pass_copy_prop(
        insns_escaping.clone(),
        &mut descs,
        3,
        &mut BytecodeCtx::new(),
    );
    assert_eq!(
        out_escaping, insns_escaping,
        "escaping staging temp across block boundary must reject multi-arg elision all-or-nothing"
    );
}

#[test]
fn copy_prop_h3_eliminates_contiguous_multi_arg_call_method_moves_end_to_end() {
    let src = r#"
class Base:
    def f(self, x):
        return x + 1

def explicit_base_call(n):
    total = 0
    o = Base()
    for i in range(n):
        total += Base.f(o, i)
    return total

def method_3arg_contig(o, a, b, c):
    return o.three(a, b, c)

def method_non_contig(o, a, b):
    return o.pair(b, a)
"#;
    let optimized = optimize(compile_fn(src));

    let base_fn = optimized
        .fn_protos
        .iter()
        .find(|p| p.name.as_ref() == "explicit_base_call")
        .expect("explicit_base_call proto");
    let loop_start = base_fn
        .code
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::ForIter(..)))
        .expect("ForIter in explicit_base_call");
    let loop_end = base_fn
        .code
        .insns
        .iter()
        .position(|insn| matches!(insn, Insn::ForIterBack(..)))
        .expect("ForIterBack in explicit_base_call");
    assert!(
        !base_fn.code.insns[loop_start..=loop_end]
            .iter()
            .any(|insn| matches!(insn, Insn::Move(..))),
        "expected ZERO staging Moves inside explicit_base_call loop; insns={:?}",
        base_fn.code.insns
    );
    let base_calls: Vec<_> = base_fn
        .code
        .insns
        .iter()
        .filter_map(|insn| match *insn {
            Insn::CallMethod {
                args_base,
                nargs: 2,
                ..
            } => Some(args_base),
            _ => None,
        })
        .collect();
    assert_eq!(base_calls.len(), 1);
    assert!(
        base_calls[0] < base_fn.code.num_locals,
        "expected Base.f(o, i) CallMethod to read contiguous locals directly; insns={:?}",
        base_fn.code.insns
    );

    let three_fn = optimized
        .fn_protos
        .iter()
        .find(|p| p.name.as_ref() == "method_3arg_contig")
        .expect("method_3arg_contig proto");
    assert!(
        !three_fn
            .code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Move(..))),
        "expected ZERO staging Moves in method_3arg_contig; insns={:?}",
        three_fn.code.insns
    );
    assert!(three_fn.code.insns.iter().any(|insn| matches!(
        *insn,
        Insn::CallMethod {
            args_base,
            nargs: 3,
            ..
        } if args_base < three_fn.code.num_locals
    )));

    let non_contig_fn = optimized
        .fn_protos
        .iter()
        .find(|p| p.name.as_ref() == "method_non_contig")
        .expect("method_non_contig proto");
    assert!(
        non_contig_fn
            .code
            .insns
            .iter()
            .any(|insn| matches!(insn, Insn::Move(..))),
        "expected non-contiguous o.pair(b, a) to keep staging Moves; insns={:?}",
        non_contig_fn.code.insns
    );
}
