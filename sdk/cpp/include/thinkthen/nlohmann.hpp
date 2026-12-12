#ifndef THINKTHEN_CPP_NLOHMANN_HPP
#define THINKTHEN_CPP_NLOHMANN_HPP
#include <thinkthen/thinkthen.hpp>
#include <nlohmann/json.hpp>
namespace thinkthen { inline namespace v0_3 {
namespace detail {
[[nodiscard]] inline bool lossless(const nlohmann::json& value) {
    if (value.is_binary() || value.is_discarded()) return false;
    if (value.is_number_float()) return std::isfinite(value.get<double>());
    if (value.is_structured()) for (const auto& item : value) if (!lossless(item)) return false;
    return true;
}
}
/// Copy a JSON object into a record, preserving invalid host values for engine rejection.
[[nodiscard]] inline owned_json_text json_record(const nlohmann::json& value) {
    if (!detail::lossless(value)) return detail::record_encoding::invalid();
    try { return owned_json_text{value.dump()}; }
    catch (const nlohmann::json::exception&) { return detail::record_encoding::invalid(); }
}
/// Serialize the error fields using the shared contract.
inline void to_json(nlohmann::json& j, const error& v) {
    // what() is the code's text, ": ", then the engine message; a code the library cannot name
    // stays its number.
    const auto* name = detail::code_name(v.raw_code());
    const std::string_view message = std::string_view{v.what()}.substr(v.code().message().size() + 2);
    j = {{"code", name ? nlohmann::json(name) : nlohmann::json(v.raw_code())}, {"message", message}};
    if (v.http_status()) j["http_status"] = *v.http_status();
}
/// Serialize the source fields using the shared contract.
inline void to_json(nlohmann::json& j, const source& v) {
    const char* backend = v.backend == backend::systemone ? "systemone" : v.backend == backend::openai ? "openai" : "stub";
    j = {{"question_identity", v.question_identity}, {"backend", backend}, {"model", v.model}};
    if (v.name) j["name"] = *v.name;
}
/// Serialize a result through the engine's canonical saved-row projection.
template<class Q, class T> void to_json(nlohmann::json& json, const row<Q, T>& value) {
    json = nlohmann::json::parse(value.to_json());
}
}}
namespace nlohmann {
/// The standard JSON conversion hook makes one JSON value a ThinkThen record.
inline thinkthen::record to_record(const json& value) { return thinkthen::json_record(value); }
}
#endif
