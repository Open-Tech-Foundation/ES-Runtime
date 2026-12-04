//! Conversions across the V8 boundary.
//!
//! Centralizes both directions: marshaling V8 values into a [`Value`] and back,
//! and building/throwing JS exceptions from any [`IntoException`]. Keeping this
//! in one module means evaluation, the op dispatcher, and snapshot building
//! share one implementation rather than each re-deriving the scope plumbing.

use es_runtime_common::{ExceptionClass, IntoException};

use crate::op::OpError;
use crate::value::Value;

/// Maximum array/object nesting [`marshal`] will descend into.
///
/// Marshaling recurses on the native stack, so an unbounded descent is a
/// process-level hazard rather than a guest-level one: V8 aborts the whole
/// isolate (`Check failed: isolate_->IsOnCentralStack()`) rather than throwing,
/// so a guest could kill the runtime by passing a deep enough literal to any op
/// at all. The cap keeps the descent inside the stack V8 hands the callback.
///
/// It also bounds every recursive consumer downstream — `serde_json::Value`
/// construction, the msgpack writer, and `Value`'s own recursive `Drop` — none
/// of which could survive a tree deeper than this either. Matches the msgpack
/// reader/writer's own limit, which is the tightest of them.
const MAX_MARSHAL_DEPTH: usize = 256;

/// Marshals a V8 value into a [`Value`].
///
/// Phase 1/2 handle the JS primitives; any other value is coerced to its
/// `String(value)` form as [`Value::Other`] (see the D3a leak note in
/// DECISIONS.md — structured marshaling is later).
///
/// Fails rather than overflowing the stack on a cyclic or excessively deep
/// value; see [`MAX_MARSHAL_DEPTH`].
pub(crate) fn marshal<'s>(
    scope: &v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<Value, OpError> {
    marshal_inner(scope, value, &mut Vec::new())
}

/// The recursive body of [`marshal`]. `ancestors` holds the containers currently
/// being descended through — the path from the root to `value`, not every value
/// seen — so a repeat is a genuine cycle and its length is the current depth.
fn marshal_inner<'s>(
    scope: &v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    ancestors: &mut Vec<v8::Local<'s, v8::Value>>,
) -> Result<Value, OpError> {
    if value.is_undefined() {
        Ok(Value::Undefined)
    } else if value.is_null() {
        Ok(Value::Null)
    } else if value.is_boolean() {
        Ok(Value::Bool(value.boolean_value(scope)))
    } else if value.is_number() {
        Ok(Value::Number(value.number_value(scope).unwrap_or(f64::NAN)))
    } else if value.is_big_int() {
        // A BigInt is a primitive, so it arrives before the object branch. It is
        // kept whole as an `i128` rather than coerced to a number, which would
        // round anything past 2^53; a value too large for `i128` has no exact
        // form here and is refused.
        let big = v8::Local::<v8::BigInt>::try_from(value).expect("checked bigint");
        Ok(Value::BigInt(bigint_to_i128(big)?))
    } else if value.is_string() {
        Ok(Value::String(js_to_string(scope, value)))
    } else if value.is_array_buffer_view() {
        // Uint8Array and other typed-array/DataView views — copied out
        // (interim; zero-copy is Phase 8). Bare ArrayBuffers are wrapped as a
        // Uint8Array in the prelude before crossing, so a view suffices here.
        let view = v8::Local::<v8::ArrayBufferView>::try_from(value).expect("checked view");
        Ok(Value::Bytes(view_to_vec(view)))
    } else if value.is_array() {
        enter(value, ancestors)?;
        let array = v8::Local::<v8::Array>::try_from(value).expect("checked array");
        let len = array.length();
        let mut items = Vec::with_capacity(len as usize);
        for i in 0..len {
            let item = array
                .get_index(scope, i)
                .unwrap_or_else(|| v8::undefined(scope).into());
            items.push(marshal_inner(scope, item, ancestors)?);
        }
        ancestors.pop();
        Ok(Value::Array(items))
    } else if value.is_object() && !value.is_function() && !value.is_promise() {
        enter(value, ancestors)?;
        let obj = v8::Local::<v8::Object>::try_from(value).expect("checked object");
        let prop_names = obj
            .get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
            .unwrap_or_else(|| v8::Array::new(scope, 0));
        let len = prop_names.length();
        let mut map = Vec::with_capacity(len as usize);
        for i in 0..len {
            let key = prop_names
                .get_index(scope, i)
                .unwrap_or_else(|| v8::undefined(scope).into());
            let val = obj
                .get(scope, key)
                .unwrap_or_else(|| v8::undefined(scope).into());
            map.push((
                js_to_string(scope, key),
                marshal_inner(scope, val, ancestors)?,
            ));
        }
        ancestors.pop();
        Ok(Value::Object(map))
    } else {
        Ok(Value::Other(js_to_string(scope, value)))
    }
}

/// Copies a typed-array or `DataView`'s bytes into an owned buffer, the one
/// copy the JS→Rust byte crossing makes (shared by [`marshal`] and typed ops'
/// `Vec<u8>` arguments).
pub(crate) fn view_to_vec(view: v8::Local<v8::ArrayBufferView>) -> Vec<u8> {
    let len = view.byte_length();
    // `vec![0u8; len]` writes zeros across the whole buffer and then hands it
    // to `copy_contents`, which immediately overwrites every one of them — a
    // second full pass over the payload to produce bytes that are discarded
    // before anything reads them. Copying into uninitialized capacity does
    // the one pass that was ever needed.
    //
    // The remaining pass is *not* worth removing, which was measured rather
    // than assumed. Handing ops a borrowed `&[u8]` into V8's backing store
    // instead — a real ABI, built and benchmarked — gained nothing:
    //
    //   * `subtle_digest` reads its bytes and keeps none, the shape that
    //     should win most. The copy is 0.8% of a 4 KiB digest and 0.9% of a
    //     256 KiB one, because SHA-256 runs at ~0.3 GB/s and a memcpy at
    //     ~30 GB/s. Unmeasurable either way.
    //   * `TextDecoder.decode` is 25% copy at 64 KiB, but borrowing cannot
    //     capture it: the result is a `String`, so the bytes get copied into
    //     that instead. Two copies before, two after — 8.90µs against 8.91µs.
    //
    // The pattern generalizes: an op whose per-byte work is slower than
    // memcpy hides the copy entirely, and that is every op worth calling.
    // Borrowing would have bought a public `Arg<'a>` type, a second dispatch
    // path, and a SharedArrayBuffer data-race hazard to keep reasoning about,
    // for nothing measurable.
    let mut buf: Vec<u8> = Vec::with_capacity(len);
    let written = view.copy_contents_uninit(&mut buf.spare_capacity_mut()[..len]);
    // SAFETY: `copy_contents_uninit` returns how many bytes it initialized,
    // writing into the `len` bytes of capacity reserved just above, so
    // `written <= len` and every byte below it is initialized.
    unsafe { buf.set_len(written) };
    buf
}

/// Pushes a container onto the descent path, refusing one that is already on it
/// (a cycle) or that would nest past [`MAX_MARSHAL_DEPTH`].
///
/// The scan is over ancestors only, so it costs at most `MAX_MARSHAL_DEPTH`
/// strict-equality checks per container and is independent of how many values
/// the tree holds in total.
fn enter<'s>(
    value: v8::Local<'s, v8::Value>,
    ancestors: &mut Vec<v8::Local<'s, v8::Value>>,
) -> Result<(), OpError> {
    // Strict equality on two objects is reference identity, which is exactly the
    // "same container again" test a cycle needs.
    if ancestors.iter().any(|seen| seen.strict_equals(value)) {
        return Err(OpError::type_error(
            "Converting circular structure to a host value",
        ));
    }
    if ancestors.len() >= MAX_MARSHAL_DEPTH {
        return Err(OpError::range_error(format!(
            "Value nests deeper than {MAX_MARSHAL_DEPTH} levels"
        )));
    }
    ancestors.push(value);
    Ok(())
}

/// Marshals a [`Value`] into a V8 value for return to JS. Consumes the value so
/// owned byte buffers move into the `ArrayBuffer` backing store without a copy.
pub(crate) fn value_to_js<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: Value,
) -> v8::Local<'s, v8::Value> {
    match value {
        Value::Undefined => v8::undefined(scope).into(),
        Value::Null => v8::null(scope).into(),
        Value::Bool(b) => v8::Boolean::new(scope, b).into(),
        Value::Number(n) => v8::Number::new(scope, n).into(),
        Value::BigInt(i) => bigint_to_js(scope, i).into(),
        Value::String(s) | Value::Other(s) => js_string(scope, &s).into(),
        Value::Bytes(bytes) => bytes_to_uint8array(scope, bytes).into(),
        Value::Array(items) => {
            let elements: Vec<v8::Local<v8::Value>> = items
                .into_iter()
                .map(|item| value_to_js(scope, item))
                .collect();
            v8::Array::new_with_elements(scope, &elements).into()
        }
        Value::Object(map) => {
            let obj = v8::Object::new(scope);
            for (key, val) in map {
                let v8_key =
                    v8::String::new(scope, &key).unwrap_or_else(|| v8::String::empty(scope));
                let v8_val = value_to_js(scope, val);
                // Keys come from a decoded document, so a plain `set` would run
                // any setter the key names on `Object.prototype` — `__proto__`
                // worst of all, which would set the prototype instead of
                // creating the key and silently drop an own property. Define an
                // own data property, which no inherited accessor can intercept.
                obj.create_data_property(scope, v8_key.into(), v8_val);
            }
            obj.into()
        }
    }
}

/// Reads a V8 `BigInt` as an `i128`.
///
/// V8 exposes only signed and unsigned 64-bit extraction, so the underlying
/// 64-bit words are read directly: two of them make an `i128`, and a BigInt
/// needing more than two cannot be carried here. The range this bridge must
/// hold is CBOR's `[-2^64, 2^64-1]`, well inside.
fn bigint_to_i128(big: v8::Local<v8::BigInt>) -> Result<i128, OpError> {
    if big.word_count() > 2 {
        return Err(OpError::range_error(out_of_range_message()));
    }
    let mut words = [0u64; 2];
    let (negative, filled) = big.to_words_array(&mut words);
    let mut magnitude: u128 = 0;
    for (i, &w) in filled.iter().enumerate() {
        magnitude |= u128::from(w) << (64 * i);
    }
    if negative {
        // `-magnitude`; `2^127` is `i128::MIN`, the one magnitude past
        // `i128::MAX` that negation still represents.
        if magnitude > (i128::MAX as u128) + 1 {
            return Err(OpError::range_error(out_of_range_message()));
        }
        Ok((magnitude as i128).wrapping_neg())
    } else if magnitude > i128::MAX as u128 {
        Err(OpError::range_error(out_of_range_message()))
    } else {
        Ok(magnitude as i128)
    }
}

/// Builds a V8 `BigInt` from an `i128`, using the narrowest constructor that
/// fits and falling back to explicit 64-bit words only for the values beyond
/// signed 64-bit.
fn bigint_to_js<'s>(scope: &mut v8::PinScope<'s, '_>, value: i128) -> v8::Local<'s, v8::BigInt> {
    if let Ok(small) = i64::try_from(value) {
        v8::BigInt::new_from_i64(scope, small)
    } else if let Ok(small) = u64::try_from(value) {
        v8::BigInt::new_from_u64(scope, small)
    } else {
        let magnitude = value.unsigned_abs();
        let words = [magnitude as u64, (magnitude >> 64) as u64];
        v8::BigInt::new_from_words(scope, value < 0, &words).expect("a two-word BigInt")
    }
}

fn out_of_range_message() -> &'static str {
    "a BigInt outside the range the host can carry"
}

/// Builds a `Uint8Array` whose `ArrayBuffer` takes ownership of `bytes` — no
/// copy; the Vec becomes the backing store.
pub(crate) fn bytes_to_uint8array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> v8::Local<'s, v8::Uint8Array> {
    let len = bytes.len();
    // A structured-clone message carrying shared memory (D269): this copy of it
    // holds that memory for as long as JS can reach it, and releases the pin
    // the receive op left to bridge the gap until now.
    let store = match crate::shared::hold(&bytes) {
        None => v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared(),
        Some(hold) => {
            crate::shared::unpin(&bytes);
            v8::ArrayBuffer::new_backing_store_from_bytes(Box::new(crate::shared::HeldBytes {
                bytes,
                _hold: hold,
            }))
            .make_shared()
        }
    };
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Uint8Array::new(scope, buffer, 0, len).expect("uint8array construction")
}

/// Builds (without throwing) the JS exception a layer error should surface as
/// (DECISIONS.md D12).
///
/// `DOMException` has no constructor in bare V8 — it is a web-platform class that
/// only exists once the runtime prelude defines it (a later phase). Until then a
/// `DOMException`-classed error is surfaced as a plain `Error` whose message is
/// prefixed with the `.name` (recorded as a D3a leak note).
pub(crate) fn build_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: &dyn IntoException,
) -> v8::Local<'s, v8::Value> {
    let exception = build_exception_inner(scope, err);
    // Stable guest-facing code (SPEC §6 Phase 13): surface as a plain `code`
    // string property on the exception, whatever its class. Defined as an own
    // data property so it shadows DOMException's legacy numeric `code` getter
    // (a prototype accessor with no setter, which would swallow a plain set).
    if let Some(code) = err.exception_code()
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(exception)
        && let Some(key) = v8::String::new(scope, "code")
        && let Some(val) = v8::String::new(scope, code.as_str())
    {
        obj.create_data_property(scope, key.into(), val.into());
    }
    exception
}

fn build_exception_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: &dyn IntoException,
) -> v8::Local<'s, v8::Value> {
    let class = err.exception_class();

    // Fallback/dynamic constructor lookup for classes V8 doesn't provide natively.
    let try_construct = |scope: &mut v8::PinScope<'s, '_>,
                         class_name: &str,
                         args: &[v8::Local<'s, v8::Value>]|
     -> Option<v8::Local<'s, v8::Value>> {
        let context = scope.get_current_context();
        let global = context.global(scope);
        let key = v8::String::new(scope, class_name)?;
        let constructor = global.get(scope, key.into())?;
        if constructor.is_function() {
            let constructor = v8::Local::<v8::Function>::try_from(constructor).ok()?;
            let exception = constructor.new_instance(scope, args)?;
            Some(exception.into())
        } else {
            None
        }
    };

    if let ExceptionClass::DomException(name) = class {
        if let Some(msg_val) = v8::String::new(scope, &err.exception_message())
            && let Some(name_val) = v8::String::new(scope, name)
            && let Some(ex) =
                try_construct(scope, "DOMException", &[msg_val.into(), name_val.into()])
        {
            return ex;
        }
    } else if let ExceptionClass::UriError = class
        && let Some(msg_val) = v8::String::new(scope, &err.exception_message())
        && let Some(ex) = try_construct(scope, "URIError", &[msg_val.into()])
    {
        return ex;
    }

    let text = match class.dom_exception_name() {
        Some(name) => format!("{name}: {}", err.exception_message()),
        None => err.exception_message(),
    };
    let message = js_string(scope, &text);
    match class {
        ExceptionClass::RangeError => v8::Exception::range_error(scope, message),
        ExceptionClass::ReferenceError => v8::Exception::reference_error(scope, message),
        ExceptionClass::SyntaxError => v8::Exception::syntax_error(scope, message),
        ExceptionClass::TypeError => v8::Exception::type_error(scope, message),
        // `Error` and any future class: default to a plain `Error`.
        _ => v8::Exception::error(scope, message),
    }
}

/// Builds the JS exception and throws it into `scope`, so a host-side error
/// becomes a thrown JS value rather than a Rust unwind (ARCHITECTURE.md §7).
pub(crate) fn throw(scope: &mut v8::PinScope<'_, '_>, err: &dyn IntoException) {
    let exception = build_exception(scope, err);
    scope.throw_exception(exception);
}

/// Renders the exception currently held by `scope` to a message, falling back to
/// `fallback` when none is present or it cannot be stringified.
pub(crate) fn describe_exception(
    scope: &mut v8::PinnedRef<'_, v8::TryCatch<v8::HandleScope>>,
    fallback: &str,
) -> String {
    let exception = match scope.exception() {
        Some(e) => e,
        None => return fallback.to_string(),
    };

    if let Some(stack) = exception_stack(scope, exception) {
        return stack;
    }

    if let Some(msg) = scope.message() {
        let text = msg.get(scope).to_rust_string_lossy(scope);
        // Fallback to building a minimal trace from v8::Message if .stack is missing
        if let Some(trace) = msg.get_stack_trace(scope)
            && trace.get_frame_count() > 0
            && let Some(frame) = trace.get_frame(scope, 0)
        {
            let file = frame
                .get_script_name_or_source_url(scope)
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_else(|| "<unknown>".to_string());
            let line = frame.get_line_number();
            let col = frame.get_column();
            return format!("{text}\n    at {file}:{line}:{col}");
        }
        return text;
    }

    js_to_string(scope, exception)
}

/// Returns the `.stack` string of an exception value, if it is an object with a
/// string `stack` property (i.e. an `Error`). Returns `None` otherwise.
fn exception_stack(
    scope: &mut v8::PinScope<'_, '_>,
    exception: v8::Local<v8::Value>,
) -> Option<String> {
    let obj = v8::Local::<v8::Object>::try_from(exception).ok()?;
    let key = v8::String::new(scope, "stack")?;
    let stack_val = obj.get(scope, key.into())?;
    stack_val
        .is_string()
        .then(|| stack_val.to_rust_string_lossy(scope))
}

/// Reads a string property of an object, or `""` if it has none.
fn string_property(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<v8::Object>,
    name: &str,
) -> String {
    let Some(key) = v8::String::new(scope, name) else {
        return String::new();
    };
    match object.get(scope, key.into()) {
        Some(value) if value.is_string() => value.to_rust_string_lossy(scope),
        _ => String::new(),
    }
}

/// Describes an exception value the way a supervisor needs it: its class, its
/// message and its stack kept apart. The location comes with the stack — see
/// [`UncaughtError::new`](es_runtime_common::UncaughtError::new).
pub(crate) fn exception_details(
    scope: &mut v8::PinScope<'_, '_>,
    exception: v8::Local<v8::Value>,
) -> es_runtime_common::UncaughtError {
    let stack = exception_stack(scope, exception).unwrap_or_default();
    let (name, message) = match v8::Local::<v8::Object>::try_from(exception) {
        Ok(object) => (
            string_property(scope, object, "name"),
            string_property(scope, object, "message"),
        ),
        Err(_) => (String::new(), String::new()),
    };
    // `throw "nope"`, or `throw {}` — no message property to read, so the value
    // itself is the description.
    let message = if message.is_empty() {
        js_to_string(scope, exception)
    } else {
        message
    };

    es_runtime_common::UncaughtError::new(name, message, stack)
}

/// Coerces any V8 value to a Rust `String` via JS `String(value)` semantics.
pub(crate) fn js_to_string(scope: &v8::PinScope<'_, '_>, value: v8::Local<v8::Value>) -> String {
    value
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default()
}

/// Builds a V8 string, falling back to an empty string if `s` exceeds V8's
/// maximum string length (vanishingly rare; never worth panicking over here).
pub(crate) fn js_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    s: &str,
) -> v8::Local<'s, v8::String> {
    v8::String::new(scope, s).unwrap_or_else(|| v8::String::empty(scope))
}
