use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::HashMap};
use stella_regex_set_core::{Options, RegexSet, uax29_boundaries};

thread_local! {
  static STATE: RefCell<State> = RefCell::new(State::default());
}

#[derive(Default)]
struct State {
  next: u32,
  sets: HashMap<u32, RegexSet>,
  inputs: HashMap<usize, Box<[u8]>>,
  output: Vec<u8>,
}

impl State {
  fn set(&self, handle: u32) -> Result<&RegexSet, String> {
    self
      .sets
      .get(&handle)
      .ok_or_else(|| "Unknown WASM matcher handle".to_owned())
  }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
  Create {
    patterns: Vec<String>,
    whole_words: bool,
    unicode_boundaries: bool,
    prepared: Option<Vec<u8>>,
  },
  Prepare {
    patterns: Vec<String>,
    whole_words: bool,
    unicode_boundaries: bool,
  },
  Free {
    handle: u32,
  },
  Counts {
    handle: u32,
  },
  IsMatch {
    handle: u32,
    haystack: String,
  },
  IsMatchBuf {
    handle: u32,
    haystack: Vec<u8>,
  },
  Find {
    handle: u32,
    haystack: String,
  },
  FindBuf {
    handle: u32,
    haystack: Vec<u8>,
  },
  Which {
    handle: u32,
    haystack: String,
  },
  Replace {
    handle: u32,
    haystack: String,
    replacements: Vec<String>,
  },
  Boundaries {
    haystack: Vec<u8>,
  },
}

#[derive(Serialize)]
struct Response {
  ok: bool,
  value: Option<serde_json::Value>,
  error: Option<String>,
}

/// Allocate an input buffer that the next [`dispatch`] call consumes.
// The export attribute is the only unsafe construct; the buffer stays owned.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn alloc(length: usize) -> *mut u8 {
  let mut input = vec![0; length].into_boxed_slice();
  let pointer = input.as_mut_ptr();
  STATE.with_borrow_mut(|state| {
    state.inputs.insert(pointer.addr(), input);
  });
  pointer
}

/// Run the serialized request in the buffer that [`alloc`] returned.
///
/// The pointer is only a key for the owned buffer, so an unknown pointer or a
/// different length traps without a memory access.
// The export attribute is the only unsafe construct.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn dispatch(pointer: *mut u8, length: usize) {
  let output = respond(run(&take_input(pointer.addr(), length)));
  STATE.with_borrow_mut(|state| state.output = output);
}

/// Remove an allocated input. A wrong address or length is a broken caller
/// contract, which stops the instance and leaves the inputs unchanged.
fn take_input(address: usize, length: usize) -> Box<[u8]> {
  let allocated = STATE
    .with_borrow(|state| state.inputs.get(&address).map(|input| input.len()));
  assert!(allocated.is_some(), "dispatch pointer must come from alloc");
  assert_eq!(allocated, Some(length), "dispatch length must match alloc");
  STATE
    .with_borrow_mut(|state| state.inputs.remove(&address))
    .unwrap_or_default()
}

/// Return the address of the last response.
// The export attribute is the only unsafe construct.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn output_pointer() -> *const u8 {
  STATE.with_borrow(|state| state.output.as_ptr())
}

/// Return the byte length of the last response.
// The export attribute is the only unsafe construct.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn output_length() -> usize {
  STATE.with_borrow(|state| state.output.len())
}

fn options(whole_words: bool, unicode_boundaries: bool) -> Options {
  Options::builder()
    .whole_words(whole_words)
    .unicode_boundaries(unicode_boundaries)
    .build()
}

/// Response for a value that JSON cannot represent.
const UNSERIALIZABLE_RESPONSE: &[u8] =
  br#"{"ok":false,"value":null,"error":"response is not serializable"}"#;

fn respond(result: Result<serde_json::Value, String>) -> Vec<u8> {
  let response = match result {
    Ok(value) => Response {
      ok: true,
      value: Some(value),
      error: None,
    },
    Err(error) => Response {
      ok: false,
      value: None,
      error: Some(error),
    },
  };
  serde_json::to_vec(&response)
    .unwrap_or_else(|_| UNSERIALIZABLE_RESPONSE.to_vec())
}

fn run(input: &[u8]) -> Result<serde_json::Value, String> {
  serde_json::from_slice(input)
    .map_err(|error| error.to_string())
    .and_then(execute)
}

fn execute(request: Request) -> Result<serde_json::Value, String> {
  STATE.with_borrow_mut(|state| {
    let value = match request {
      Request::Create {
        patterns,
        whole_words,
        unicode_boundaries,
        prepared,
      } => {
        let opts = options(whole_words, unicode_boundaries);
        let set = match prepared {
          Some(bytes) => RegexSet::with_prepared(patterns, opts, &bytes),
          None => RegexSet::new(patterns, opts),
        }
        .map_err(|e| e.to_string())?;
        state.next = state
          .next
          .checked_add(1)
          .ok_or("WASM matcher handle overflow")?;
        let handle = state.next;
        state.sets.insert(handle, set);
        serde_json::json!(handle)
      }
      Request::Prepare {
        patterns,
        whole_words,
        unicode_boundaries,
      } => serde_json::json!(
        RegexSet::prepare(patterns, options(whole_words, unicode_boundaries))
          .map_err(|e| e.to_string())?
      ),
      Request::Free { handle } => {
        state.sets.remove(&handle);
        serde_json::Value::Null
      }
      Request::Boundaries { haystack } => serde_json::json!(
        uax29_boundaries(&haystack).map_err(|e| e.to_string())?
      ),
      Request::Counts { handle } => {
        serde_json::json!(state.set(handle)?.engine_path_counts())
      }
      Request::IsMatch { handle, haystack } => {
        serde_json::json!(state.set(handle)?.is_match(&haystack))
      }
      Request::IsMatchBuf { handle, haystack } => serde_json::json!(
        state
          .set(handle)?
          .is_match_buf(&haystack)
          .map_err(|e| e.to_string())?
      ),
      Request::Find { handle, haystack } => serde_json::json!(
        state
          .set(handle)?
          .find_iter_packed(&haystack)
          .map_err(|e| e.to_string())?
      ),
      Request::FindBuf { handle, haystack } => serde_json::json!(
        state
          .set(handle)?
          .find_iter_packed_buf(&haystack)
          .map_err(|e| e.to_string())?
      ),
      Request::Which { handle, haystack } => {
        serde_json::json!(state.set(handle)?.which_match(&haystack))
      }
      Request::Replace {
        handle,
        haystack,
        replacements,
      } => serde_json::json!(
        state
          .set(handle)?
          .replace_all(&haystack, &replacements)
          .map_err(|e| e.to_string())?
      ),
    };
    Ok(value)
  })
}

#[cfg(test)]
mod tests {
  use super::{STATE, UNSERIALIZABLE_RESPONSE};
  use super::{
    alloc, dispatch, output_length, output_pointer, respond, run, take_input,
  };

  #[test]
  fn rejects_malformed_requests() -> serde_json::Result<()> {
    let response: serde_json::Value =
      serde_json::from_slice(&respond(run(b"nope")))?;
    assert_eq!(response.get("ok"), Some(&serde_json::json!(false)));
    Ok(())
  }

  #[test]
  fn reports_unknown_handles_for_every_matcher_request() {
    for request in [
      r#"{"op":"counts","handle":7}"#,
      r#"{"op":"is_match","handle":7,"haystack":""}"#,
      r#"{"op":"is_match_buf","handle":7,"haystack":[]}"#,
      r#"{"op":"find","handle":7,"haystack":""}"#,
      r#"{"op":"find_buf","handle":7,"haystack":[]}"#,
      r#"{"op":"which","handle":7,"haystack":""}"#,
      r#"{"op":"replace","handle":7,"haystack":"","replacements":[]}"#,
    ] {
      assert_eq!(
        run(request.as_bytes()),
        Err("Unknown WASM matcher handle".to_owned()),
        "{request}"
      );
    }
  }

  #[test]
  #[should_panic(expected = "dispatch pointer must come from alloc")]
  fn unknown_inputs_stop_the_instance() {
    drop(take_input(0, 0));
  }

  #[test]
  #[should_panic(expected = "dispatch length must match alloc")]
  fn wrong_lengths_stop_the_instance() {
    drop(take_input(alloc(4).addr(), 5));
  }

  #[test]
  fn a_wrong_length_keeps_the_input_for_the_right_call() {
    let pointer = alloc(4);
    for length in [0, 3, 5, usize::MAX] {
      assert!(
        std::panic::catch_unwind(|| take_input(pointer.addr(), length))
          .is_err(),
        "{length}"
      );
    }
    dispatch(pointer, 4);
    STATE.with_borrow(|state| {
      assert!(state.inputs.is_empty(), "dispatch consumes the input");
      assert!(state.output.starts_with(br#"{"ok":false"#), "zeroed input");
      assert_eq!(output_length(), state.output.len());
      assert_eq!(output_pointer(), state.output.as_ptr());
    });
  }

  #[test]
  fn fallback_response_is_valid_json() -> serde_json::Result<()> {
    let response: serde_json::Value =
      serde_json::from_slice(UNSERIALIZABLE_RESPONSE)?;
    assert_eq!(response.get("ok"), Some(&serde_json::json!(false)));
    Ok(())
  }
}
