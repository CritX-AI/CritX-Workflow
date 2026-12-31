//! Fixed shape predicates for portable preferences.
use serde_json::Value;
fn field(v: &Value) -> bool {
    (v == "critx-agent-config/1")
}
fn positive(v: &Value) -> bool {
    (v.as_u64().is_some_and(|n| n >= 1))
}
fn id(v: &Value) -> bool {
    (v.as_str().is_some_and(|s| {
        critx_wire::validate_identifier(s, "ID").is_ok()
            && !s.is_empty()
            && s.chars().count() <= 128
    }))
}
fn field_2(v: &Value) -> bool {
    (v == true)
}
fn delete(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("$delete").is_some_and(field_2) && m.keys().all(|k| matches!(k.as_str(), "$delete"))
    }))
}
fn id_patch(v: &Value) -> bool {
    (id(v) || delete(v))
}
fn text(v: &Value) -> bool {
    (v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 256))
}
fn digest(v: &Value) -> bool {
    (v.as_str()
        .is_some_and(|s| critx_wire::Digest::parse(s).is_ok()))
}
fn raw(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("path").is_some_and(text)
            && m.get("sha256").is_some_and(digest)
            && m.get("bytes").is_some_and(positive)
            && m.keys()
                .all(|k| matches!(k.as_str(), "path" | "sha256" | "bytes"))
    }))
}
fn choice(v: &Value) -> bool {
    (raw(v) || delete(v))
}
fn roles(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(choice)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn number(v: &Value) -> bool {
    (v.as_f64().is_some_and(|n| n >= 0.0 && n <= 2.0))
}
fn choice_2(v: &Value) -> bool {
    (number(v) || delete(v))
}
fn number_2(v: &Value) -> bool {
    (v.as_f64().is_some_and(|n| n >= 0.0 && n <= 1.0))
}
fn choice_3(v: &Value) -> bool {
    (number_2(v) || delete(v))
}
fn positive_patch(v: &Value) -> bool {
    (positive(v) || delete(v))
}
fn inference(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("temperature").is_none_or(choice_2)
            && m.get("top_p").is_none_or(choice_3)
            && m.get("max_output_tokens").is_none_or(positive_patch)
            && m.get("reasoning").is_none_or(id_patch)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "temperature" | "top_p" | "max_output_tokens" | "reasoning"
                )
            })
    }))
}
fn inference_patch(v: &Value) -> bool {
    (inference(v) || delete(v))
}
fn assignment(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("model_ref").is_none_or(id_patch)
            && m.get("context_ref").is_none_or(id_patch)
            && m.get("inference").is_none_or(inference_patch)
            && m.keys()
                .all(|k| matches!(k.as_str(), "model_ref" | "context_ref" | "inference"))
    }))
}
fn assignment_patch(v: &Value) -> bool {
    (assignment(v) || delete(v))
}
fn assignments(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(assignment_patch)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn choice_4(v: &Value) -> bool {
    (assignments(v) || delete(v))
}
fn profiles(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(choice_4)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn text_patch(v: &Value) -> bool {
    (text(v) || delete(v))
}
fn ids(v: &Value) -> bool {
    (v.as_array().is_some_and(|a| {
        a.iter().all(id)
            && a.len() <= 256
            && a.iter()
                .filter_map(Value::as_str)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == a.len()
    }))
}
fn ids_patch(v: &Value) -> bool {
    (ids(v) || delete(v))
}
fn model(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("provider").is_none_or(id_patch)
            && m.get("model").is_none_or(id_patch)
            && m.get("requested_revision").is_none_or(text_patch)
            && m.get("adapter").is_none_or(id_patch)
            && m.get("tokenizer").is_none_or(id_patch)
            && m.get("budget_policy").is_none_or(id_patch)
            && m.get("fallback_models").is_none_or(ids_patch)
            && m.get("inference").is_none_or(inference_patch)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "provider"
                        | "model"
                        | "requested_revision"
                        | "adapter"
                        | "tokenizer"
                        | "budget_policy"
                        | "fallback_models"
                        | "inference"
                )
            })
    }))
}
fn choice_5(v: &Value) -> bool {
    (model(v) || delete(v))
}
fn models(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(choice_5)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn field_3(v: &Value) -> bool {
    (v == "none")
}
fn object(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("mode").is_some_and(field_3) && m.keys().all(|k| matches!(k.as_str(), "mode"))
    }))
}
fn field_4(v: &Value) -> bool {
    (v == "attached")
}
fn field_5(v: &Value) -> bool {
    (matches!(v.as_str(), Some("read") | Some("read_write")))
}
fn attachment(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("binding").is_some_and(id)
            && m.get("snapshot").is_some_and(raw)
            && m.get("access").is_some_and(field_5)
            && m.keys()
                .all(|k| matches!(k.as_str(), "binding" | "snapshot" | "access"))
    }))
}
fn array(v: &Value) -> bool {
    (v.as_array()
        .is_some_and(|a| a.iter().all(attachment) && a.len() <= 256 && a.len() >= 1))
}
fn object_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("mode").is_some_and(field_4)
            && m.get("attachments").is_some_and(array)
            && m.keys()
                .all(|k| matches!(k.as_str(), "mode" | "attachments"))
    }))
}
fn memory(v: &Value) -> bool {
    (object(v) || object_2(v))
}
fn choice_6(v: &Value) -> bool {
    (memory(v) || delete(v))
}
fn field_6(v: &Value) -> bool {
    (matches!(v.as_str(), Some("in_process") | Some("separate_session")))
}
fn choice_7(v: &Value) -> bool {
    (field_6(v) || delete(v))
}
fn field_7(v: &Value) -> bool {
    (matches!(v.as_str(), Some("none") | Some("evidence")))
}
fn choice_8(v: &Value) -> bool {
    (field_7(v) || delete(v))
}
fn resources(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("context_tokens").is_none_or(positive_patch)
            && m.get("output_tokens").is_none_or(positive_patch)
            && m.get("wall_seconds").is_none_or(positive_patch)
            && m.get("memory_bytes").is_none_or(positive_patch)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "context_tokens" | "output_tokens" | "wall_seconds" | "memory_bytes"
                )
            })
    }))
}
fn choice_9(v: &Value) -> bool {
    (resources(v) || delete(v))
}
fn context(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("runtime").is_none_or(id_patch)
            && m.get("tools").is_none_or(ids_patch)
            && m.get("environment").is_none_or(id_patch)
            && m.get("memory").is_none_or(choice_6)
            && m.get("read_scopes").is_none_or(ids_patch)
            && m.get("write_scopes").is_none_or(ids_patch)
            && m.get("retention").is_none_or(id_patch)
            && m.get("export_policy").is_none_or(id_patch)
            && m.get("sensitivity").is_none_or(id_patch)
            && m.get("isolation").is_none_or(choice_7)
            && m.get("evidence_capture").is_none_or(choice_8)
            && m.get("resources").is_none_or(choice_9)
            && m.get("capabilities").is_none_or(ids_patch)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "runtime"
                        | "tools"
                        | "environment"
                        | "memory"
                        | "read_scopes"
                        | "write_scopes"
                        | "retention"
                        | "export_policy"
                        | "sensitivity"
                        | "isolation"
                        | "evidence_capture"
                        | "resources"
                        | "capabilities"
                )
            })
    }))
}
fn choice_10(v: &Value) -> bool {
    (context(v) || delete(v))
}
fn contexts(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(choice_10)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn field_8(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| m.len() <= 64))
}
fn field_9(v: &Value) -> bool {
    (assignments(v)) && (field_8(v))
}
pub(super) fn config_record(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("format").is_some_and(field)
            && m.get("revision").is_some_and(positive)
            && m.get("selection").is_none_or(id_patch)
            && m.get("roles").is_some_and(roles)
            && m.get("profiles").is_some_and(profiles)
            && m.get("models").is_some_and(models)
            && m.get("contexts").is_some_and(contexts)
            && m.get("role_overrides").is_some_and(field_9)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "format"
                        | "revision"
                        | "selection"
                        | "roles"
                        | "profiles"
                        | "models"
                        | "contexts"
                        | "role_overrides"
                )
            })
    }))
}
fn field_10(v: &Value) -> bool {
    (v == "critx-agent-role/1")
}
fn string(v: &Value) -> bool {
    (v.as_str()
        .is_some_and(|s| !s.is_empty() && s.chars().count() <= 4096))
}
fn string_2(v: &Value) -> bool {
    (v.as_str().is_some_and(|s| {
        critx_wire::validate_reference(s, "reference").is_ok() && !s.is_empty() && s.len() <= 256
    }))
}
fn raw_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("path").is_some_and(string_2)
            && m.get("sha256").is_some_and(digest)
            && m.get("bytes").is_some_and(positive)
            && m.keys()
                .all(|k| matches!(k.as_str(), "path" | "sha256" | "bytes"))
    }))
}
fn boolean(v: &Value) -> bool {
    (v.is_boolean())
}
pub(super) fn role_record(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("format").is_some_and(field_10)
            && m.get("id").is_some_and(id)
            && m.get("class").is_some_and(id)
            && m.get("purpose").is_some_and(string)
            && m.get("instructions").is_some_and(raw_2)
            && m.get("input").is_some_and(raw_2)
            && m.get("output").is_some_and(raw_2)
            && m.get("required_capabilities").is_some_and(ids)
            && m.get("isolation").is_some_and(field_6)
            && m.get("memory_off").is_some_and(boolean)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "format"
                        | "id"
                        | "class"
                        | "purpose"
                        | "instructions"
                        | "input"
                        | "output"
                        | "required_capabilities"
                        | "isolation"
                        | "memory_off"
                )
            })
    }))
}
fn field_11(v: &Value) -> bool {
    (v == "critx-agent-resolution/1")
}
fn field_12(v: &Value) -> bool {
    (matches!(
        v.as_str(),
        Some("installation")
            | Some("repository")
            | Some("mission")
            | Some("user")
            | Some("session")
    ))
}
fn integer(v: &Value) -> bool {
    (v.as_u64().is_some_and(|n| n >= 1 && n <= 1048576))
}
fn object_3(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("layer").is_some_and(field_12)
            && m.get("path").is_some_and(text)
            && m.get("revision").is_some_and(positive)
            && m.get("sha256").is_some_and(digest)
            && m.get("bytes").is_some_and(integer)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "layer" | "path" | "revision" | "sha256" | "bytes"
                )
            })
    }))
}
fn array_2(v: &Value) -> bool {
    (v.as_array()
        .is_some_and(|a| a.iter().all(object_3) && a.len() <= 5 && a.len() >= 1))
}
fn integer_2(v: &Value) -> bool {
    (v.as_u64().is_some_and(|n| n <= 4))
}
fn string_3(v: &Value) -> bool {
    (v.as_str().is_some_and(|s| s.chars().count() <= 4096))
}
fn origin(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("source").is_some_and(integer_2)
            && m.get("pointer").is_some_and(string_3)
            && m.get("binding").is_none_or(raw)
            && m.keys()
                .all(|k| matches!(k.as_str(), "source" | "pointer" | "binding"))
    }))
}
fn object_4(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| m.values().all(origin)))
}
fn definition(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("format").is_some_and(field_10)
            && m.get("id").is_some_and(id)
            && m.get("class").is_some_and(id)
            && m.get("purpose").is_some_and(string)
            && m.get("instructions").is_some_and(raw)
            && m.get("input").is_some_and(raw)
            && m.get("output").is_some_and(raw)
            && m.get("required_capabilities").is_some_and(ids)
            && m.get("isolation").is_some_and(field_6)
            && m.get("memory_off").is_some_and(boolean)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "format"
                        | "id"
                        | "class"
                        | "purpose"
                        | "instructions"
                        | "input"
                        | "output"
                        | "required_capabilities"
                        | "isolation"
                        | "memory_off"
                )
            })
    }))
}
fn inference_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("temperature").is_some_and(number)
            && m.get("top_p").is_some_and(number_2)
            && m.get("max_output_tokens").is_some_and(positive)
            && m.get("reasoning").is_some_and(id)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "temperature" | "top_p" | "max_output_tokens" | "reasoning"
                )
            })
    }))
}
fn assignment_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("model_ref").is_some_and(id)
            && m.get("context_ref").is_some_and(id)
            && m.get("inference").is_some_and(inference_2)
            && m.keys()
                .all(|k| matches!(k.as_str(), "model_ref" | "context_ref" | "inference"))
    }))
}
fn model_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("provider").is_some_and(text)
            && m.get("model").is_some_and(text)
            && m.get("requested_revision").is_some_and(text)
            && m.get("adapter").is_some_and(id)
            && m.get("tokenizer").is_some_and(id)
            && m.get("budget_policy").is_some_and(id)
            && m.get("fallback_models").is_some_and(ids)
            && m.get("inference").is_some_and(inference_2)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "provider"
                        | "model"
                        | "requested_revision"
                        | "adapter"
                        | "tokenizer"
                        | "budget_policy"
                        | "fallback_models"
                        | "inference"
                )
            })
    }))
}
fn resources_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("context_tokens").is_some_and(positive)
            && m.get("output_tokens").is_some_and(positive)
            && m.get("wall_seconds").is_some_and(positive)
            && m.get("memory_bytes").is_some_and(positive)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "context_tokens" | "output_tokens" | "wall_seconds" | "memory_bytes"
                )
            })
    }))
}
fn context_2(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("runtime").is_some_and(id)
            && m.get("tools").is_some_and(ids)
            && m.get("environment").is_some_and(id)
            && m.get("memory").is_some_and(memory)
            && m.get("read_scopes").is_some_and(ids)
            && m.get("write_scopes").is_some_and(ids)
            && m.get("retention").is_some_and(id)
            && m.get("export_policy").is_some_and(id)
            && m.get("sensitivity").is_some_and(id)
            && m.get("isolation").is_some_and(field_6)
            && m.get("evidence_capture").is_some_and(field_7)
            && m.get("resources").is_some_and(resources_2)
            && m.get("capabilities").is_some_and(ids)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "runtime"
                        | "tools"
                        | "environment"
                        | "memory"
                        | "read_scopes"
                        | "write_scopes"
                        | "retention"
                        | "export_policy"
                        | "sensitivity"
                        | "isolation"
                        | "evidence_capture"
                        | "resources"
                        | "capabilities"
                )
            })
    }))
}
fn role(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("definition_ref").is_some_and(raw)
            && m.get("definition").is_some_and(definition)
            && m.get("assignment").is_some_and(assignment_2)
            && m.get("model").is_some_and(model_2)
            && m.get("context").is_some_and(context_2)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "definition_ref" | "definition" | "assignment" | "model" | "context"
                )
            })
    }))
}
fn object_5(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.values().all(role)
            && m.keys()
                .all(|s| critx_wire::validate_identifier(s, "ID").is_ok())
    })) && (v.as_object().is_some_and(|m| m.len() <= 256))
}
fn array_3(v: &Value) -> bool {
    (v.as_array()
        .is_some_and(|a| a.iter().all(raw) && a.len() <= 16 && a.len() >= 1))
}
fn array_4(v: &Value) -> bool {
    (v.as_array()
        .is_some_and(|a| a.iter().all(string_3) && a.len() <= 256))
}
pub(super) fn resolution_record(v: &Value) -> bool {
    (v.as_object().is_some_and(|m| {
        m.get("format").is_some_and(field_11)
            && m.get("selected_profile").is_some_and(id)
            && m.get("sources").is_some_and(array_2)
            && m.get("origins").is_some_and(object_4)
            && m.get("masks").is_some_and(object_4)
            && m.get("roles").is_some_and(object_5)
            && m.get("policy_bindings").is_some_and(array_3)
            && m.get("admitted_policy_digest").is_some_and(digest)
            && m.get("diagnostics").is_some_and(array_4)
            && m.get("effective_digest").is_some_and(digest)
            && m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "format"
                        | "selected_profile"
                        | "sources"
                        | "origins"
                        | "masks"
                        | "roles"
                        | "policy_bindings"
                        | "admitted_policy_digest"
                        | "diagnostics"
                        | "effective_digest"
                )
            })
    }))
}
