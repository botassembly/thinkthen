#include "duckdb.hpp"
#include "duckdb/parser/parsed_data/create_table_function_info.hpp"
#include "duckdb/common/string_util.hpp"
#include "duckdb/common/types/column/column_data_collection.hpp"
#include "duckdb/main/client_context.hpp"
#include "duckdb/main/client_context_state.hpp"
#include "duckdb/main/extension/extension_loader.hpp"
#include "duckdb/planner/operator/logical_extension_operator.hpp"
#include "duckdb/planner/operator/logical_get.hpp"
#include "duckdb/execution/physical_plan_generator.hpp"
#include "duckdb/function/cast/cast_function_set.hpp"
#include "duckdb/function/scalar_function.hpp"
#include "duckdb/parallel/meta_pipeline.hpp"
#include "duckdb/parallel/pipeline.hpp"
#include "thinkthen_sql.h"
#include "yyjson.hpp"
#include <atomic>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <memory>
#include <mutex>
#include <map>

namespace {
using namespace duckdb;
using namespace duckdb_yyjson;
using ClientOwner = std::shared_ptr<thinkthen_client>;
using CallOwner = std::unique_ptr<thinkthen_sql_call, decltype(&thinkthen_sql_call_free)>;
using QuestionOwner = std::shared_ptr<thinkthen_question>;
using RoutineOwner = std::shared_ptr<thinkthen_sql_routine>;
using Document = std::unique_ptr<yyjson_doc, decltype(&yyjson_doc_free)>;
struct BufferOwner {
    thinkthen_buffer value{};
    ~BufferOwner(){thinkthen_buffer_free(&value);}
};
struct RowOwner {
    thinkthen_row value{};
    RowOwner() { value.struct_size = sizeof(value); }
    ~RowOwner() { thinkthen_row_free(&value); }
};
struct ErrorOwner {
    thinkthen_error value{};
    ErrorOwner() { value.struct_size = sizeof(value); }
    ~ErrorOwner() { thinkthen_error_free(&value); }
};
const char *Bytes(const string &value) { return value.data(); }
string Text(const thinkthen_buffer &value) { return string(reinterpret_cast<const char *>(value.data), value.len); }
LogicalType EnumType(std::initializer_list<const char *> names) {
    Vector values(LogicalTypeId::VARCHAR, names.size());
    idx_t index = 0;
    for (auto name : names) values.SetValue(index++, Value(name));
    return LogicalType::ENUM(values, names.size());
}
#include "contract_types.hpp"
void Checked(int32_t result, ErrorOwner &error) {
    if (result >= 0) return;
    auto code = thinkthen_code_name(error.value.code);
    if (!code) throw InvalidInputException("usage.abi: unknown engine error code");
    throw InvalidInputException("%s: %s", code, Text(error.value.message).c_str());
}
string Quote(const string &value) {
    auto doc = yyjson_mut_doc_new(nullptr);
    yyjson_mut_doc_set_root(doc, yyjson_mut_strncpy(doc, value.data(), value.size()));
    auto text = yyjson_mut_write(doc, 0, nullptr);
    string result(text);
    std::free(text); yyjson_mut_doc_free(doc);
    return result;
}
// A list, map or struct argument goes to the library as JSON text.
string Encode(const Value &value) {
    if (value.IsNull()) return "null";
    auto type = value.type();
    if (type.id() == LogicalTypeId::LIST) {
        string result = "[";
        for (auto &child : ListValue::GetChildren(value)) {
            if (result.size() > 1) result += ",";
            result += Encode(child);
        }
        return result + "]";
    }
    if (type.id() == LogicalTypeId::MAP) {
        string result = "{";
        for (auto &entry : MapValue::GetChildren(value)) {
            auto &pair = StructValue::GetChildren(entry);
            if (pair[0].IsNull()) throw InvalidInputException("usage.option: description keys cannot be NULL");
            if (result.size() > 1) result += ",";
            result += Quote(pair[0].GetValue<string>()) + ":" + Encode(pair[1]);
        }
        return result + "}";
    }
    if (type.id() == LogicalTypeId::STRUCT) {
        string result = "{";
        auto &children = StructValue::GetChildren(value);
        for (idx_t i = 0; i < children.size(); ++i) {
            if (children[i].IsNull()) continue;
            if (result.size() > 1) result += ",";
            result += Quote(StructType::GetChildName(type, i).GetIdentifierName()) + ":" + Encode(children[i]);
        }
        return result + "}";
    }
    if (type == LogicalType::JSON()) return value.GetValue<string>();
    if (type.id() == LogicalTypeId::VARCHAR || type.id() == LogicalTypeId::ENUM) return Quote(value.ToString());
    return value.ToString();
}
// One SQL value as the library reads it. Text points into held, which outlives the call.
thinkthen_sql_cell Cell(const Value &value, std::deque<string> &held) {
    thinkthen_sql_cell cell{};
    cell.kind = THINKTHEN_SQL_NULL;
    if (value.IsNull()) return cell;
    auto text = [&](uint32_t kind, string data) {
        held.push_back(std::move(data));
        cell.kind = kind;
        cell.text = {held.back().data(), held.back().size()};
    };
    switch (value.type().id()) {
    case LogicalTypeId::BOOLEAN: cell.kind = THINKTHEN_SQL_BOOLEAN; cell.boolean = value.GetValue<bool>() ? 1 : 0; break;
    case LogicalTypeId::UBIGINT:
        // Past the signed range, the digits go as text, which the library refuses where it wants a number.
        if (value.GetValue<uint64_t>() > static_cast<uint64_t>(NumericLimits<int64_t>::Maximum())) { text(THINKTHEN_SQL_TEXT, value.ToString()); break; }
        cell.kind = THINKTHEN_SQL_INTEGER; cell.integer = value.GetValue<int64_t>(); break;
    case LogicalTypeId::TINYINT: case LogicalTypeId::SMALLINT: case LogicalTypeId::INTEGER: case LogicalTypeId::BIGINT:
    case LogicalTypeId::UTINYINT: case LogicalTypeId::USMALLINT: case LogicalTypeId::UINTEGER:
        cell.kind = THINKTHEN_SQL_INTEGER; cell.integer = value.GetValue<int64_t>(); break;
    case LogicalTypeId::FLOAT: case LogicalTypeId::DOUBLE: case LogicalTypeId::DECIMAL:
        cell.kind = THINKTHEN_SQL_REAL; cell.real = value.GetValue<double>(); break;
    case LogicalTypeId::LIST: case LogicalTypeId::MAP: case LogicalTypeId::STRUCT: text(THINKTHEN_SQL_JSON, Encode(value)); break;
    default: text(value.type() == LogicalType::JSON() ? THINKTHEN_SQL_JSON : THINKTHEN_SQL_TEXT, value.ToString());
    }
    return cell;
}
thinkthen_sql_argument Argument(const char *name, const Value &value, std::deque<string> &held) {
    return {{name, std::strlen(name)}, Cell(value, held)};
}
ClientOwner Client(const std::map<string, Value> &settings) {
    std::deque<string> held;
    vector<thinkthen_sql_argument> arguments;
    for (auto &item : settings) arguments.push_back(Argument(item.first.c_str(), item.second, held));
    BufferOwner json;
    ErrorOwner error;
    Checked(thinkthen_sql_settings_from_arguments(arguments.data(), arguments.size(), &json.value, &error.value), error);
    thinkthen_client *client = nullptr;
    auto text = Text(json.value);
    Checked(thinkthen_sql_client_open(Bytes(text), text.size(), &client, &error.value), error);
    return ClientOwner(client, thinkthen_client_free);
}
struct Session : ClientContextState {
    std::mutex mutex;
    std::map<string, Value> settings;
    ClientOwner client;
    ClientOwner Current() {
        std::lock_guard<std::mutex> lock(mutex);
        if (!client) client = Client(settings);
        return client;
    }
    void Configure(const string &key, const Value &value) {
        std::lock_guard<std::mutex> lock(mutex);
        auto replacement = settings;
        if (value.IsNull()) replacement.erase(key);
        else replacement[key] = value;
        auto admitted = Client(replacement);
        settings = std::move(replacement); client = std::move(admitted);
    }
};
ClientOwner Current(ClientContext &context) { return context.registered_state->GetOrCreate<Session>("thinkthen")->Current(); }
template <int Option> void Configure(ClientContext &context, SetScope scope, Value &value) {
    if (scope == SetScope::GLOBAL) throw InvalidInputException("usage.option: ThinkThen settings are session-only");
    context.registered_state->GetOrCreate<Session>("thinkthen")->Configure(SettingKey(Option), value);
}
// Cast one value. A cast's local state can own the text its result points to, as the state of
// DuckDB's JSON cast does, so copy the value out before that state goes. Value::CastAs and
// Value::DefaultCastAs free the state first, so nothing here calls them.
Value CastValue(CastFunctionSet &set, GetCastFunctionInput &input, const Value &value, const LogicalType &type) {
    auto cast = set.GetCastFunction(value.type(), type, input);
    unique_ptr<FunctionLocalState> state;
    if (cast.HasInitLocalState()) {
        CastLocalStateParameters parameters(input.context, cast.GetCastData());
        state = cast.InitLocalState(parameters);
    }
    Vector source(value, count_t(1));
    Vector result(type);
    string error;
    CastParameters parameters(cast.GetCastData(), false, &error, state.get());
    if (!cast.Cast(source, result, 1, parameters)) throw InvalidInputException("Failed to cast value: %s", error);
    return result.GetValue(0);
}
// With the casts this database has, its JSON functions' among them.
Value DatabaseCast(ClientContext &context, const Value &value, const LogicalType &type) {
    GetCastFunctionInput input(context);
    return CastValue(CastFunctionSet::Get(context), input, value, type);
}
// With only the casts built into DuckDB.
Value BuiltInCast(const Value &value, const LogicalType &type) {
    CastFunctionSet set;
    GetCastFunctionInput input;
    return CastValue(set, input, value, type);
}
string Write(yyjson_val *value) {
    size_t length = 0;
    auto text = yyjson_val_write(value, 0, &length);
    if (!text) throw InvalidInputException("usage.abi: the library gave JSON that could not be written again");
    string result(text, length);
    std::free(text);
    return result;
}
// DuckDB's JSON cast wants each field of a STRUCT and no other, but a value may leave a
// field out, as an annotate outcome does. Write the JSON again with each field the type
// names, null where the value has none.
string Complete(yyjson_val *value, const LogicalType &type) {
    if (!value || yyjson_is_null(value)) return "null";
    string result;
    size_t index, count;
    yyjson_val *key, *item;
    if (type.id() == LogicalTypeId::STRUCT && yyjson_is_obj(value)) {
        for (auto &child : StructType::GetChildTypes(type)) {
            string name = child.first.c_str();
            result += (result.empty() ? "{" : ",") + Quote(name) + ":" +
                Complete(yyjson_obj_getn(value, name.data(), name.size()), child.second);
        }
        return result.empty() ? "{}" : result + "}";
    }
    if (type.id() == LogicalTypeId::MAP && yyjson_is_obj(value)) {
        yyjson_obj_foreach(value, index, count, key, item)
            result += (result.empty() ? "{" : ",") + Write(key) + ":" + Complete(item, MapType::ValueType(type));
        return result.empty() ? "{}" : result + "}";
    }
    if (type.id() == LogicalTypeId::LIST && yyjson_is_arr(value)) {
        yyjson_arr_foreach(value, index, count, item)
            result += (result.empty() ? "[" : ",") + Complete(item, ListType::GetChildType(type));
        return result.empty() ? "[]" : result + "]";
    }
    return Write(value);
}
// A nested value comes as JSON text; DuckDB's JSON functions give it the column's type.
Value Nested(ClientContext &context, const string &text, const LogicalType &type) {
    auto json = BuiltInCast(Value(text), LogicalType::JSON());
    if (type == LogicalType::JSON()) return json;
    try { return DatabaseCast(context, json, type); }
    catch (const Exception &) {}
    Document doc(yyjson_read(text.data(), text.size(), 0), yyjson_doc_free);
    if (!doc) throw InvalidInputException("usage.abi: the library gave a value that is not JSON");
    return DatabaseCast(context, BuiltInCast(Value(Complete(yyjson_doc_get_root(doc.get()), type)), LogicalType::JSON()), type);
}
Value Scalar(const Value &value, const LogicalType &type) {
    if (value.type() == type) return value;
    try { return BuiltInCast(value, type); }
    catch (const Exception &) { throw InvalidInputException("usage.abi: the library gave %s, which is not a %s", value.ToString(), type.ToString()); }
}
// One finished column of a row, as the library gives it, in the column's DuckDB type.
Value Finished(ClientContext &context, const thinkthen_row &row, uint32_t column, const LogicalType &type) {
    thinkthen_sql_cell cell{};
    ErrorOwner error;
    Checked(thinkthen_sql_row_cell(&row, column, &cell, &error.value), error);
    switch (cell.kind) {
    case THINKTHEN_SQL_NULL: return Value(type);
    case THINKTHEN_SQL_BOOLEAN: return Scalar(Value::BOOLEAN(cell.boolean != 0), type);
    case THINKTHEN_SQL_INTEGER: return Scalar(Value::BIGINT(cell.integer), type);
    case THINKTHEN_SQL_REAL: return Scalar(Value::DOUBLE(cell.real), type);
    case THINKTHEN_SQL_TEXT: return Scalar(Value(string(cell.text.data, cell.text.len)), type);
    case THINKTHEN_SQL_JSON: return Nested(context, string(cell.text.data, cell.text.len), type);
    default: throw InvalidInputException("usage.abi: unknown SQL value kind");
    }
}
// Unified live retained byte budget matching core (128 MiB); chunks spill to DuckDB's
// buffer-managed ColumnDataCollection whenever a rank/routine-with-rank runs or live heap
// retained chunks would exceed this budget.
constexpr uint64_t RETAINED_BYTE_BUDGET = 128ULL * 1024ULL * 1024ULL;
struct PipelineCount { idx_t value = 1; };
struct Binding : FunctionData {
    string function, identity, name;
    uint32_t id = 0;
    bool json = false, has_name = false, raise_if_failed = false, spills_retained = false;
    bool is_run = false, encode_record = false;
    idx_t record = DConstants::INVALID_INDEX;
    idx_t choices_col = DConstants::INVALID_INDEX;
    std::shared_ptr<PipelineCount> pipelines = std::make_shared<PipelineCount>();
    vector<LogicalType> types;
    QuestionOwner question;
    RoutineOwner routine;
    Value distinct;
    int64_t max_asks = 0;
    unique_ptr<FunctionData> Copy() const override { return make_uniq<Binding>(*this); }
    bool Equals(const FunctionData &other) const override {
        auto &value = other.Cast<Binding>();
        return identity == value.identity && json == value.json && record == value.record &&
            choices_col == value.choices_col && is_run == value.is_run &&
            encode_record == value.encode_record && routine.get() == value.routine.get() &&
            max_asks == value.max_asks && spills_retained == value.spills_retained && types == value.types;
    }
};
struct RetainedChunk {
    DataChunk source;
    unique_ptr<ColumnDataCollection> spilled;
    idx_t remaining = 0;
    uint64_t bytes = 0;
};
struct LocalInvocation : LocalTableFunctionState {
    bool finalized = false, submitted = false;
};
struct Invocation : GlobalTableFunctionState {
    std::mutex mutex;
    std::atomic<idx_t> remaining_pipelines{0};
    CallOwner call{nullptr, thinkthen_sql_call_free};
    bool ended = false;
    uint64_t position = 0;
    std::map<uint64_t, RetainedChunk> retained;
    uint64_t retained_bytes = 0;
    ColumnDataScanState ranked_scan;
    DataChunk ranked_chunk;
    uint64_t ranked_chunk_end = 0;
    idx_t ranked_chunk_index = DConstants::INVALID_INDEX;
};
#ifdef THINKTHEN_TEST_BUILD
// The most input chunks any statement held at once since this was last read, for tests.
std::atomic<idx_t> held_peak{0};
void HeldPeak(DataChunk &, ExpressionState &, Vector &result) {
    result.SetVectorType(VectorType::CONSTANT_VECTOR);
    result.SetValue(0, Value::BIGINT(static_cast<int64_t>(held_peak.exchange(0))));
}
#endif
unique_ptr<GlobalTableFunctionState> Init(ClientContext &context, TableFunctionInitInput &input) {
    auto &bind = input.bind_data->Cast<Binding>();
    auto client = Current(context);
    auto state = make_uniq<Invocation>();
    state->remaining_pipelines = bind.pipelines->value;
    thinkthen_sql_call *call = nullptr;
    ErrorOwner error;
    if (bind.is_run) {
        std::deque<string> held;
        thinkthen_sql_cell distinct_cell{};
        const thinkthen_sql_cell *distinct_ptr = nullptr;
        if (!bind.distinct.IsNull()) {
            distinct_cell = Cell(bind.distinct, held);
            distinct_ptr = &distinct_cell;
        }
        Checked(thinkthen_sql_call_open_routine(client.get(), bind.routine.get(), distinct_ptr, bind.max_asks, &call, &error.value), error);
    } else {
        thinkthen_text name{Bytes(bind.name), bind.name.size()};
        Checked(thinkthen_sql_call_open_question(client.get(), bind.question.get(), bind.has_name ? &name : nullptr, &call, &error.value), error);
    }
    state->call.reset(call);
    Checked(thinkthen_sql_call_set_raise_if_failed(call, bind.raise_if_failed, &error.value), error);
    return state;
}
uint8_t Interrupted(void *context) { return static_cast<ClientContext *>(context)->IsInterrupted() ? 1 : 0; }
void CheckInterrupt(ClientContext &context, Invocation &state) {
    if (context.IsInterrupted()) { state.call.reset(); throw InterruptException(); }
}
// The result columns, after the input's own, in the order the guide gives them.
const uint32_t COLUMNS[] = {THINKTHEN_SQL_COLUMN_POSITION, THINKTHEN_SQL_COLUMN_ID_JSON, THINKTHEN_SQL_COLUMN_ANSWER,
    THINKTHEN_SQL_COLUMN_PROBABILITY, THINKTHEN_SQL_COLUMN_STATUS, THINKTHEN_SQL_COLUMN_ERROR_CODE,
    THINKTHEN_SQL_COLUMN_ERROR_MESSAGE, THINKTHEN_SQL_COLUMN_ERROR_HTTP_STATUS, THINKTHEN_SQL_COLUMN_SOURCE,
    THINKTHEN_SQL_COLUMN_DETAIL};
const uint32_t COLUMNS_RUN[] = {THINKTHEN_SQL_COLUMN_POSITION, THINKTHEN_SQL_COLUMN_ID_JSON, THINKTHEN_SQL_COLUMN_ANSWER,
    THINKTHEN_SQL_COLUMN_PROBABILITY, THINKTHEN_SQL_COLUMN_STATUS, THINKTHEN_SQL_COLUMN_ERROR_CODE,
    THINKTHEN_SQL_COLUMN_ERROR_MESSAGE, THINKTHEN_SQL_COLUMN_ERROR_HTTP_STATUS, THINKTHEN_SQL_COLUMN_SOURCE,
    THINKTHEN_SQL_COLUMN_DETAIL, THINKTHEN_SQL_COLUMN_RULE};
void Emit(ClientContext &context, DataChunk &output, const thinkthen_row &row, Invocation &state, const Binding &bind) {
    auto original = state.retained.lower_bound(row.position);
    if (original == state.retained.end()) throw InvalidInputException("usage.abi: unknown row position");
    auto &retained = original->second;
    auto size = retained.spilled ? retained.spilled->Count() : retained.source.size();
    if (row.position <= original->first - size) throw InvalidInputException("usage.abi: unknown row position");
    auto offset = row.position - (original->first - size) - 1;
    auto *source = &retained.source;
    if (retained.spilled) {
        // Each input chunk has its own spill collection, so an arbitrary ranked
        // position never scans the whole table. Keep only the selected chunk's
        // pages pinned; FetchChunk would duplicate its entire string heap.
        auto chunk_index = offset / STANDARD_VECTOR_SIZE;
        if (state.ranked_chunk_end != original->first || state.ranked_chunk_index > chunk_index) {
            state.ranked_scan = ColumnDataScanState{};
            retained.spilled->InitializeScan(state.ranked_scan, ColumnDataScanProperties::ALLOW_ZERO_COPY);
            state.ranked_chunk_end = original->first;
            state.ranked_chunk_index = DConstants::INVALID_INDEX;
        }
        while (state.ranked_chunk_index == DConstants::INVALID_INDEX || state.ranked_chunk_index < chunk_index) {
            if (!retained.spilled->Scan(state.ranked_scan, state.ranked_chunk))
                throw InvalidInputException("usage.abi: unknown row position");
            state.ranked_chunk_index = state.ranked_chunk_index == DConstants::INVALID_INDEX ? 0 : state.ranked_chunk_index + 1;
        }
        source = &state.ranked_chunk;
        offset %= STANDARD_VECTOR_SIZE;
    }
    idx_t col = 0;
    for (; col < source->ColumnCount(); ++col) output.data[col].Append(source->GetValue(col, offset));
    if (bind.is_run) {
        for (auto column : COLUMNS_RUN) { output.data[col].Append(Finished(context, row, column, bind.types[col])); ++col; }
    } else {
        for (auto column : COLUMNS) { output.data[col].Append(Finished(context, row, column, bind.types[col])); ++col; }
    }
    if (--retained.remaining == 0) {
        // Let go of the scan over this chunk's spill before the spill itself.
        if (state.ranked_chunk_end == original->first) {
            state.ranked_chunk.Reset();
            state.ranked_scan = ColumnDataScanState{};
            state.ranked_chunk_end = 0;
        }
        state.retained_bytes -= retained.bytes;
        state.retained.erase(original);
    }
}
// Free each input chunk whose every row the library has settled: returned already, or
// declined by a filter, which returns no row for it. A rank settles none, so each of its
// chunks goes when its last row has been returned.
void Settle(Invocation &state) {
    auto settled = thinkthen_sql_call_settled(state.call.get());
    while (!state.retained.empty() && state.retained.begin()->first <= settled) {
        auto first = state.retained.begin();
        if (state.ranked_chunk_end == first->first) {
            state.ranked_chunk.Reset();
            state.ranked_scan = ColumnDataScanState{};
            state.ranked_chunk_end = 0;
        }
        state.retained_bytes -= first->second.bytes;
        state.retained.erase(first);
    }
}
uint64_t ChunkBytes(DataChunk &input) {
    uint64_t total = static_cast<uint64_t>(input.size()) * static_cast<uint64_t>(input.ColumnCount()) * 32ULL;
    for (idx_t col = 0; col < input.ColumnCount(); ++col) {
        auto type = input.data[col].GetType();
        if (type.id() == LogicalTypeId::VARCHAR || type == LogicalType::JSON()) {
            for (idx_t row = 0; row < input.size(); ++row) {
                auto val = input.GetValue(col, row);
                if (!val.IsNull()) total += val.GetValue<string>().size();
            }
        } else if (type.id() == LogicalTypeId::LIST || type.id() == LogicalTypeId::MAP || type.id() == LogicalTypeId::STRUCT) {
            for (idx_t row = 0; row < input.size(); ++row) {
                auto val = input.GetValue(col, row);
                if (!val.IsNull()) total += Encode(val).size();
            }
        }
    }
    return total;
}
void SpillChunk(ClientContext &context, Invocation &state, RetainedChunk &retained, DataChunk &chunk) {
    retained.spilled = make_uniq<ColumnDataCollection>(context, chunk.GetTypes());
    if (!state.ranked_chunk.ColumnCount()) retained.spilled->InitializeScanChunk(state.ranked_chunk);
    retained.spilled->Append(chunk);
}
void Submit(ClientContext &context, Invocation &state, const Binding &bind, DataChunk &input) {
    vector<string> values;
    values.reserve(input.size());
    vector<thinkthen_sql_input> records;
    records.reserve(input.size());
    state.position += input.size();
    // An empty chunk keeps nothing, and must not replace the chunk that ends at this position.
    if (input.size()) {
        auto chunk_bytes = ChunkBytes(input);
        auto &retained = state.retained[state.position];
        retained.remaining = input.size();
        if (bind.spills_retained || state.retained_bytes + chunk_bytes > RETAINED_BYTE_BUDGET) {
            if (state.retained_bytes + chunk_bytes > RETAINED_BYTE_BUDGET) {
                for (auto &entry : state.retained) {
                    auto &held = entry.second;
                    if (!held.spilled && held.source.size()) {
                        SpillChunk(context, state, held, held.source);
                        held.source.Destroy();
                        state.retained_bytes -= held.bytes;
                        held.bytes = 0;
                    }
                }
            }
            SpillChunk(context, state, retained, input);
            retained.bytes = 0;
        } else {
            retained.source.Initialize(context, input.GetTypes(), input.size());
            input.Copy(retained.source);
            retained.bytes = chunk_bytes;
            state.retained_bytes += chunk_bytes;
        }
    }
#ifdef THINKTHEN_TEST_BUILD
    for (auto held = held_peak.load(); held < state.retained.size() && !held_peak.compare_exchange_weak(held, state.retained.size());) {}
#endif
    for (idx_t i = 0; i < input.size(); ++i) {
        CheckInterrupt(context, state);
        auto value = input.GetValue(bind.record, i);
        if (value.IsNull()) { records.push_back({THINKTHEN_RECORD_MISSING, nullptr, 0}); continue; }
        if (bind.choices_col != DConstants::INVALID_INDEX) {
            auto ch = input.GetValue(bind.choices_col, i);
            string encoded_choices;
            if (ch.IsNull()) encoded_choices = "null";
            else if (ch.type().id() == LogicalTypeId::LIST || ch.type().id() == LogicalTypeId::STRUCT || ch.type().id() == LogicalTypeId::MAP)
                encoded_choices = Encode(ch);
            else if (ch.type() == LogicalType::JSON())
                encoded_choices = ch.GetValue<string>();
            else if (ch.type().id() == LogicalTypeId::VARCHAR) {
                auto raw = ch.GetValue<string>();
                Document probe(yyjson_read(raw.data(), raw.size(), 0), yyjson_doc_free);
                encoded_choices = probe ? raw : Quote(raw);
            } else encoded_choices = Encode(ch);
            values.push_back("{\"text\":" + Quote(value.GetValue<string>()) + ",\"candidates\":" + encoded_choices + "}");
            records.push_back({static_cast<uint32_t>(THINKTHEN_RECORD_JSON), Bytes(values.back()), values.back().size()});
            continue;
        }
        if (bind.encode_record) {
            values.push_back(Encode(value));
            records.push_back({static_cast<uint32_t>(THINKTHEN_RECORD_JSON), Bytes(values.back()), values.back().size()});
            continue;
        }
        values.push_back(value.GetValue<string>());
        records.push_back({static_cast<uint32_t>(bind.json ? THINKTHEN_RECORD_JSON : THINKTHEN_RECORD_TEXT),
                           Bytes(values.back()), values.back().size()});
    }
    ErrorOwner error;
    Checked(thinkthen_sql_call_send_chunk(state.call.get(), records.data(), records.size(), &error.value), error);
}
// The one polling loop: add rows to output until it is full, the library asks for input or
// ends, or it has rows in hand and nothing more is ready. Returns what stopped it, or
// THINKTHEN_OK when output is full.
int32_t Fill(ClientContext &context, Invocation &state, const Binding &bind, DataChunk &output, idx_t &count) {
    while (count < STANDARD_VECTOR_SIZE) {
        RowOwner row;
        ErrorOwner error;
        auto result = thinkthen_sql_call_poll(state.call.get(), count ? 0 : 20, Interrupted, &context, &row.value, &error.value);
        CheckInterrupt(context, state);
        Checked(result, error);
        if (result == THINKTHEN_OK) { Emit(context, output, row.value, state, bind); ++count; }
        Settle(state);
        if (result == THINKTHEN_NEEDS_INPUT || result == THINKTHEN_END || (result == THINKTHEN_PENDING && count)) return result;
    }
    return THINKTHEN_OK;
}
OperatorResultType Run(ExecutionContext &context, TableFunctionInput &data, DataChunk &input, DataChunk &output) {
    auto &state = data.global_state->Cast<Invocation>();
    std::lock_guard<std::mutex> lock(state.mutex);
    auto &bind = data.bind_data->Cast<Binding>();
    auto &local = data.local_state->Cast<LocalInvocation>();
    idx_t count = 0;
    for (;;) {
        auto result = Fill(context.client, state, bind, output, count);
        if (result == THINKTHEN_NEEDS_INPUT && !local.submitted) { Submit(context.client, state, bind, input); local.submitted = true; continue; }
        output.CheckCardinality(count);
        if (result == THINKTHEN_NEEDS_INPUT) { local.submitted = false; return OperatorResultType::NEED_MORE_INPUT; }
        return result == THINKTHEN_END && !count ? OperatorResultType::FINISHED : OperatorResultType::HAVE_MORE_OUTPUT;
    }
}
OperatorFinalizeResultType Final(ExecutionContext &context, TableFunctionInput &data, DataChunk &output) {
    auto &state = data.global_state->Cast<Invocation>();
    std::lock_guard<std::mutex> lock(state.mutex);
    auto &bind = data.bind_data->Cast<Binding>();
    auto &local = data.local_state->Cast<LocalInvocation>();
    if (!local.finalized) {
        local.finalized = true;
        --state.remaining_pipelines;
    }
    if (state.remaining_pipelines) return OperatorFinalizeResultType::FINISHED;
    if (!state.ended) { thinkthen_sql_call_end_input(state.call.get()); state.ended = true; }
    idx_t count = 0;
    auto result = Fill(context.client, state, bind, output, count);
    output.CheckCardinality(count);
    return result == THINKTHEN_END && !count ? OperatorFinalizeResultType::FINISHED : OperatorFinalizeResultType::HAVE_MORE_OUTPUT;
}
struct Sequential : PhysicalOperator {
    std::shared_ptr<PipelineCount> pipelines;
    Sequential(PhysicalPlan &plan, vector<LogicalType> types, std::shared_ptr<PipelineCount> pipelines)
        : PhysicalOperator(plan, PhysicalOperatorType::EXTENSION, std::move(types), 1), pipelines(std::move(pipelines)) {}
    void BuildPipelines(Pipeline &current, MetaPipeline &meta) override {
        PhysicalOperator::BuildPipelines(current, meta);
        // UNION and outer joins may create several input pipelines. Count the
        // actual consumers, rather than guessing from the logical query tree.
        vector<shared_ptr<Pipeline>> consumers;
        meta.GetPipelines(consumers, false);
        pipelines->value = 0;
        for (auto &pipeline : consumers) {
            for (auto &op : meta.GetState().GetPipelineOperators(*pipeline)) {
                if (&op.get() == this) ++pipelines->value;
            }
        }
    }
    OperatorResultType Execute(ExecutionContext &, DataChunk &input, DataChunk &output, GlobalOperatorState &, OperatorState &) const override {
        output.Reference(input); return OperatorResultType::NEED_MORE_INPUT;
    }
    bool ParallelOperator() const override { return false; }
    OrderPreservationType OperatorOrder() const override { return OrderPreservationType::FIXED_ORDER; }
};
struct LogicalSequential : LogicalExtensionOperator {
    std::shared_ptr<PipelineCount> pipelines;
    explicit LogicalSequential(unique_ptr<LogicalOperator> child)
        : pipelines(child->Cast<LogicalGet>().bind_data->Cast<Binding>().pipelines) { children.push_back(std::move(child)); }
    vector<ColumnBinding> GetColumnBindings() override { return children[0]->GetColumnBindings(); }
    void ResolveTypes() override { types = children[0]->types; }
    string GetExtensionName() const override { return "thinkthen"; }
    bool SupportSerialization() const override { return false; }
    PhysicalOperator &CreatePlan(ClientContext &, PhysicalPlanGenerator &planner) override {
        auto &child = planner.CreatePlan(*children[0]);
        auto &op = planner.Make<Sequential>(types, pipelines); op.children.push_back(child); return op;
    }
};
// thinkthen_call runs one general request, written as JSON, and gives each result as JSON.
struct CallBinding : FunctionData {
    string request;
    unique_ptr<FunctionData> Copy() const override { return make_uniq<CallBinding>(*this); }
    bool Equals(const FunctionData &other) const override { return request == other.Cast<CallBinding>().request; }
};
struct CallState : GlobalTableFunctionState {
    CallOwner call{nullptr, thinkthen_sql_call_free};
    bool ended = false;
};
unique_ptr<FunctionData> CallBind(ClientContext &, TableFunctionBindInput &input, vector<LogicalType> &types, vector<Identifier> &names) {
    auto bind = make_uniq<CallBinding>();
    bind->request = input.inputs[0].IsNull() ? "null" : input.inputs[0].ToString();
    types = {LogicalType::JSON()};
    names = {Identifier("result")};
    return bind;
}
unique_ptr<GlobalTableFunctionState> CallInit(ClientContext &context, TableFunctionInitInput &input) {
    auto &bind = input.bind_data->Cast<CallBinding>();
    auto client = Current(context);
    auto state = make_uniq<CallState>();
    thinkthen_sql_call *call = nullptr;
    ErrorOwner error;
    Checked(thinkthen_sql_call_open_json(client.get(), Bytes(bind.request), bind.request.size(), &call, &error.value), error);
    state->call.reset(call);
    return state;
}
void CallScan(ClientContext &context, TableFunctionInput &data, DataChunk &output) {
    auto &state = data.global_state->Cast<CallState>();
    idx_t count = 0;
    while (!state.ended && count < STANDARD_VECTOR_SIZE) {
        BufferOwner result;
        ErrorOwner error;
        auto status = thinkthen_sql_call_poll_json(state.call.get(), count ? 0 : 20, Interrupted, &context, &result.value, &error.value);
        if (context.IsInterrupted()) { state.call.reset(); throw InterruptException(); }
        Checked(status, error);
        if (status == THINKTHEN_OK) { output.data[0].Append(BuiltInCast(Value(Text(result.value)), LogicalType::JSON())); ++count; }
        else if (status == THINKTHEN_NEEDS_INPUT) thinkthen_sql_call_end_input(state.call.get());
        else if (status == THINKTHEN_END) state.ended = true;
        else if (count) break;
    }
    output.CheckCardinality(count);
}
Value Argument(TableFunctionBindInput &input, const string &name, idx_t position = DConstants::INVALID_INDEX) {
    auto found = input.named_parameters.find(Identifier(name));
    if (position < input.inputs.size()) {
        if (found != input.named_parameters.end()) throw InvalidInputException("usage.question: duplicate %s", name);
        return input.inputs[position];
    }
    return found == input.named_parameters.end() ? Value() : found->second;
}
const char *RequiredList(const string &function) {
    for (auto name : {"choices", "labels", "levels", "kinds", "rules", "questions"})
        if (HasArgument(function, name)) return name;
    return nullptr;
}
void TextArgument(const string &name, const Value &value) {
    if (!value.IsNull() && value.type().id() != LogicalTypeId::VARCHAR)
        throw InvalidInputException("usage.option: %s expects VARCHAR, received %s", name, value.type().ToString());
}
// The library builds the question from the SQL arguments, by name, and refuses a bad one.
QuestionOwner Admit(TableFunctionBindInput &input, const Binding &bind) {
    std::deque<string> held;
    vector<thinkthen_sql_argument> arguments;
    auto list = RequiredList(bind.function);
    bool wording = HasArgument(bind.function, "question");
    if (wording) arguments.push_back(Argument("question", input.inputs[1], held));
    if (bind.function == "choose") {
        auto choices = Argument(input, "choices", 2);
        auto choices_field = Argument(input, "choices_field");
        auto field = Argument(input, "field");
        if (bind.choices_col != DConstants::INVALID_INDEX) {
            if (!choices.IsNull() || !choices_field.IsNull() || !field.IsNull())
                throw InvalidInputException("usage.argument: choices_column cannot be combined with choices, choices_field, or field");
            arguments.push_back(Argument("field", Value("/text"), held));
            arguments.push_back(Argument("choices_field", Value("/candidates"), held));
        } else {
            if (!choices.IsNull()) arguments.push_back(Argument("choices", choices, held));
            if (!choices_field.IsNull()) arguments.push_back(Argument("choices_field", choices_field, held));
            if (choices.IsNull() && choices_field.IsNull()) arguments.push_back(Argument("choices", Value(), held));
            if (!field.IsNull()) arguments.push_back(Argument("field", field, held));
        }
        auto nota = Argument(input, "none_of_the_above");
        if (!nota.IsNull()) arguments.push_back(Argument("none_of_the_above", nota, held));
        for (auto name : {"descriptions", "threshold"}) {
            auto value = Argument(input, name);
            if (!value.IsNull()) arguments.push_back(Argument(name, value, held));
        }
    } else {
        if (list) arguments.push_back(Argument(list, Argument(input, list, wording ? 2 : 1), held));
        for (auto name : {"descriptions", "threshold", "low", "high", "field", "top", "yes_means", "no_means", "unit"}) {
            auto value = Argument(input, name);
            if (!value.IsNull()) arguments.push_back(Argument(name, value, held));
        }
    }
    thinkthen_question *raw = nullptr;
    ErrorOwner error;
    Checked(thinkthen_sql_question_from_arguments(static_cast<thinkthen_function>(bind.id), arguments.data(), arguments.size(), &raw, &error.value), error);
    return QuestionOwner(raw, thinkthen_question_free);
}
Document Parse(const string &text) {
    Document doc(yyjson_read(text.data(), text.size(), 0), yyjson_doc_free);
    if (!doc) throw InvalidInputException("usage.question: questions must be JSON");
    return doc;
}
LogicalType StepAnnotationType(yyjson_val *steps, bool bare) {
    child_list_t<LogicalType> fields;
    size_t index, size; yyjson_val *key, *child;
    yyjson_obj_foreach(steps, index, size, key, child) {
        auto function = yyjson_get_str(child);
        if (!function) throw InvalidInputException("usage.question: missing step function");
        fields.emplace_back(yyjson_get_str(key), bare ? AnswerType(function) : LogicalType::STRUCT({
            {"function", LogicalTypeId::VARCHAR}, {"status", StatusType()},
            {"answer", AnswerType(function)}, {"probability", LogicalTypeId::DOUBLE},
            {"error", LogicalType::STRUCT({{"code", CodeType()}, {"message", LogicalTypeId::VARCHAR}, {"http_status", LogicalTypeId::BIGINT}})},
            {"detail", DetailType(function)}}));
    }
    return LogicalType::STRUCT(std::move(fields));
}
string RoutineFunctionName(const string &answer_type) {
    if (answer_type == "boolean") return "decide";
    if (answer_type == "string") return "choose";
    if (answer_type == "labels") return "tag";
    if (answer_type == "number") return "score";
    if (answer_type == "position") return "rank";
    if (answer_type == "span") return "find";
    if (answer_type == "names") return "recognize";
    if (answer_type == "relations") return "relate";
    throw InvalidInputException("usage.abi: unknown routine answer type %s", answer_type);
}
unique_ptr<LogicalOperator> BindRun(ClientContext &, TableFunctionBindInput &input, TableIndex index, vector<Identifier> &names) {
    auto bind = make_uniq<Binding>();
    bind->function = "run";
    bind->is_run = true;
    if (input.inputs.size() < 2 || input.inputs[1].IsNull() || input.inputs[1].type().id() != LogicalTypeId::VARCHAR)
        throw InvalidInputException("usage.argument: thinkthen_run requires a string literal routine_id");
    auto routine_id = input.inputs[1].GetValue<string>();
    thinkthen_sql_routine *raw_routine = nullptr;
    ErrorOwner error;
    Checked(thinkthen_sql_routine_open(nullptr, 0, Bytes(routine_id), routine_id.size(), &raw_routine, &error.value), error);
    bind->routine = RoutineOwner(raw_routine, thinkthen_sql_routine_free);
    BufferOwner desc_buf;
    Checked(thinkthen_sql_routine_describe(bind->routine.get(), &desc_buf.value, &error.value), error);
    auto desc_text = Text(desc_buf.value);
    Document desc_doc(yyjson_read(desc_text.data(), desc_text.size(), 0), yyjson_doc_free);
    if (!desc_doc) throw InvalidInputException("usage.abi: invalid routine description JSON");
    auto root = yyjson_doc_get_root(desc_doc.get());
    auto answer_type_val = yyjson_obj_get(root, "answer_type");
    auto card_val = yyjson_obj_get(root, "row_cardinality");
    auto scalar_val = yyjson_obj_get(root, "scalar_text");
    auto steps_val = yyjson_obj_get(root, "step_functions");
    string answer_type = answer_type_val && yyjson_is_str(answer_type_val) ? yyjson_get_str(answer_type_val) : "";
    string cardinality = card_val && yyjson_is_str(card_val) ? yyjson_get_str(card_val) : "preserve";
    bool scalar_text = scalar_val && yyjson_is_true(scalar_val);
    bind->spills_retained = (cardinality == "rank" || answer_type == "position");

    auto record = Argument(input, "record");
    TextArgument("record", record);
    auto record_name = record.IsNull() ? "record" : record.GetValue<string>();
    for (idx_t i = 0; i < input.input_table_names.size(); ++i) {
        if (input.input_table_names[i] == Identifier(record_name)) bind->record = i;
    }
    if (bind->record == DConstants::INVALID_INDEX)
        throw InvalidInputException("usage.sql-selection: record column %s was not found; select a VARCHAR, JSON or STRUCT column with record := 'column_name'", record_name);
    auto rec_type = input.input_table_types[bind->record];
    if (rec_type.id() == LogicalTypeId::STRUCT) {
        bind->encode_record = true;
        bind->json = true;
    } else if (rec_type == LogicalType::JSON()) {
        bind->json = true;
    } else if (rec_type.id() == LogicalTypeId::VARCHAR) {
        bind->json = !scalar_text;
    } else {
        throw InvalidInputException("usage.sql-selection: record column %s expects VARCHAR, JSON or STRUCT, received %s", record_name, rec_type.ToString());
    }

    bind->distinct = Argument(input, "distinct_mode");
    auto max_asks = Argument(input, "max_asks_per_record");
    if (!max_asks.IsNull()) {
        if (max_asks.type().id() != LogicalTypeId::INTEGER && max_asks.type().id() != LogicalTypeId::BIGINT &&
            max_asks.type().id() != LogicalTypeId::UINTEGER && max_asks.type().id() != LogicalTypeId::UBIGINT)
            throw InvalidInputException("usage.argument: max_asks_per_record expects an integer, received %s", max_asks.type().ToString());
        bind->max_asks = max_asks.GetValue<int64_t>();
        if (bind->max_asks <= 0)
            throw InvalidInputException("usage.argument: max_asks_per_record must be a positive integer");
    }
    auto raise = Argument(input, "raise_if_failed");
    if (!raise.IsNull()) {
        if (raise.type().id() != LogicalTypeId::BOOLEAN)
            throw InvalidInputException("usage.option: raise_if_failed expects BOOLEAN, received %s", raise.type().ToString());
        bind->raise_if_failed = raise.GetValue<bool>();
    }

    LogicalType answer, detail;
    if (answer_type == "annotate" && steps_val && yyjson_is_obj(steps_val)) {
        answer = StepAnnotationType(steps_val, true);
        detail = StepAnnotationType(steps_val, false);
    } else if (answer_type == "annotate") {
        answer = LogicalType::JSON();
        detail = LogicalType::JSON();
    } else {
        auto fn_name = RoutineFunctionName(answer_type);
        answer = AnswerType(fn_name);
        detail = DetailType(fn_name);
    }
    names = {"position", "id", "answer", "probability", "status", "error_code", "error_message", "error_http_status", "source", "detail", "rule"};
    vector<LogicalType> types{LogicalTypeId::BIGINT, LogicalType::JSON(), answer, LogicalTypeId::DOUBLE, StatusType(), CodeType(), LogicalTypeId::VARCHAR, LogicalTypeId::BIGINT, SourceType(), detail, RuleType()};
    case_insensitive_set_t reserved;
    for (auto &col_name : names) reserved.insert(col_name.GetIdentifierName());
    for (auto &col_name : input.input_table_names) if (!reserved.insert(col_name.GetIdentifierName()).second) throw InvalidInputException("usage.sql-selection: duplicate or reserved input column %s; alias it, for example id AS item_id", col_name);
    names.insert(names.begin(), input.input_table_names.begin(), input.input_table_names.end());
    types.insert(types.begin(), input.input_table_types.begin(), input.input_table_types.end());
    bind->types = types;
    bind->identity = "run:" + routine_id + desc_text;
    for (auto &value : input.named_parameters) bind->identity += value.first.GetIdentifierName() + Encode(value.second);
    auto fn = input.table_function; fn.bind_operator = nullptr;
    auto get = make_uniq<LogicalGet>(index, std::move(fn), std::move(bind), types, names);
    get->input_table_types = input.input_table_types; get->input_table_names = input.input_table_names;
    for (idx_t i = 0; i < types.size(); ++i) get->AddColumnId(i);
    return make_uniq<LogicalSequential>(std::move(get));
}
// Annotate's columns have a field for each of its questions, typed by that question's function.
LogicalType AnnotationType(yyjson_val *questions, bool bare) {
    child_list_t<LogicalType> fields;
    size_t index, size; yyjson_val *key, *child;
    yyjson_obj_foreach(questions, index, size, key, child) {
        auto function = yyjson_get_str(yyjson_obj_get(child, "function"));
        if (!function) throw InvalidInputException("usage.question: missing annotation function");
        fields.emplace_back(yyjson_get_str(key), bare ? AnswerType(function) : LogicalType::STRUCT({
            {"function", LogicalTypeId::VARCHAR}, {"status", StatusType()},
            {"answer", AnswerType(function)}, {"probability", LogicalTypeId::DOUBLE},
            {"error", LogicalType::STRUCT({{"code", CodeType()}, {"message", LogicalTypeId::VARCHAR}, {"http_status", LogicalTypeId::BIGINT}})},
            {"detail", DetailType(function)}}));
    }
    return LogicalType::STRUCT(std::move(fields));
}
unique_ptr<LogicalOperator> Bind(ClientContext &, TableFunctionBindInput &input, TableIndex index, vector<Identifier> &names) {
    auto bind = make_uniq<Binding>();
    bind->function = input.table_function.GetName().GetIdentifierName().substr(10);
    // Spill retained input chunks for rank and any future routine containing rank.
    bind->spills_retained = (bind->function == "rank");
    for (auto id : FunctionIds) if (bind->function == FunctionName(id)) bind->id = id;
    bind->record = DConstants::INVALID_INDEX;
    auto record = Argument(input, "record");
    TextArgument("record", record);
    auto record_name = record.IsNull() ? "record" : record.GetValue<string>();
    for (idx_t i = 0; i < input.input_table_names.size(); ++i) {
        if (input.input_table_names[i] == Identifier(record_name)) bind->record = i;
    }
    if (bind->record == DConstants::INVALID_INDEX)
        throw InvalidInputException("usage.sql-selection: record column %s was not found; select a VARCHAR or JSON column with record := 'column_name'", record_name);
    if (input.input_table_types[bind->record].id() != LogicalTypeId::VARCHAR)
        throw InvalidInputException("usage.sql-selection: record column %s expects VARCHAR or JSON, received %s", record_name, input.input_table_types[bind->record].ToString());
    bind->json = input.input_table_types[bind->record] == LogicalType::JSON();
    if (bind->function == "choose") {
        auto choices_col = Argument(input, "choices_column");
        if (!choices_col.IsNull()) {
            TextArgument("choices_column", choices_col);
            auto col_name = choices_col.GetValue<string>();
            for (idx_t i = 0; i < input.input_table_names.size(); ++i) {
                if (input.input_table_names[i] == Identifier(col_name)) bind->choices_col = i;
            }
            if (bind->choices_col == DConstants::INVALID_INDEX)
                throw InvalidInputException("usage.sql-selection: choices_column %s was not found", col_name);
            bind->json = true;
        }
    }
    bind->question = Admit(input, *bind);
    auto name = Argument(input, "name");
    TextArgument("name", name);
    bind->has_name = !name.IsNull();
    if (bind->has_name) bind->name = name.GetValue<string>();
    LogicalType answer, detail;
    if (bind->function == "annotate") {
        // Text holds the questions' JSON as it is, as Cell reads it; JSON is text too.
        auto raw = Argument(input, "questions", 1);
        auto questions = Parse(raw.type().id() == LogicalTypeId::VARCHAR ? raw.ToString() : Encode(raw));
        answer = AnnotationType(yyjson_doc_get_root(questions.get()), true);
        detail = AnnotationType(yyjson_doc_get_root(questions.get()), false);
    } else {
        answer = AnswerType(bind->function);
        detail = DetailType(bind->function);
    }
    names = {"position", "id", "answer", "probability", "status", "error_code", "error_message", "error_http_status", "source", "detail"};
    vector<LogicalType> types{LogicalTypeId::BIGINT, LogicalType::JSON(), answer, LogicalTypeId::DOUBLE, StatusType(), CodeType(), LogicalTypeId::VARCHAR, LogicalTypeId::BIGINT, SourceType(), detail};
    auto raise = Argument(input, "raise_if_failed");
    if (!raise.IsNull()) {
        if (raise.type().id() != LogicalTypeId::BOOLEAN)
            throw InvalidInputException("usage.option: raise_if_failed expects BOOLEAN, received %s", raise.type().ToString());
        bind->raise_if_failed = raise.GetValue<bool>();
    }
    case_insensitive_set_t reserved;
    for (auto &name : names) reserved.insert(name.GetIdentifierName());
    for (auto &name : input.input_table_names) if (!reserved.insert(name.GetIdentifierName()).second) throw InvalidInputException("usage.sql-selection: duplicate or reserved input column %s; alias it, for example id AS doc_id", name);
    names.insert(names.begin(), input.input_table_names.begin(), input.input_table_names.end());
    types.insert(types.begin(), input.input_table_types.begin(), input.input_table_types.end());
    bind->types = types;
    bind->identity = bind->function + bind->name;
    for (idx_t i = 1; i < input.inputs.size(); ++i) bind->identity += Encode(input.inputs[i]);
    for (auto &value : input.named_parameters) bind->identity += value.first.GetIdentifierName() + Encode(value.second);
    auto fn = input.table_function; fn.bind_operator = nullptr;
    auto get = make_uniq<LogicalGet>(index, std::move(fn), std::move(bind), types, names);
    get->input_table_types = input.input_table_types; get->input_table_names = input.input_table_names;
    for (idx_t i = 0; i < types.size(); ++i) get->AddColumnId(i);
    return make_uniq<LogicalSequential>(std::move(get));
}
void Load(ExtensionLoader &loader) {
    if (!thinkthen_abi_compatible(THINKTHEN_ABI_VERSION, thinkthen_abi_version()))
        throw InvalidInputException("%s: %s", THINKTHEN_ABI_ERROR_CODE, THINKTHEN_ABI_ERROR_MESSAGE);
    loader.RegisterType("thinkthen_status", StatusType());
    loader.RegisterType("thinkthen_error_code", CodeType());
    auto &config = DBConfig::GetConfig(loader.GetDatabaseInstance());
    TT_REGISTER_SETTINGS
    for (auto id : FunctionIds) {
        string function = FunctionName(id);
        auto list = RequiredList(function);
        // The library admits rule fields, including omitted reads/either. A
        // fixed struct signature would require those optional fields in DuckDB 2.
        vector<LogicalType> args{LogicalTypeId::TABLE};
        if (HasArgument(function, "question")) args.push_back(LogicalType::ANY);
        TableFunction fn(Identifier("thinkthen_" + function), args, nullptr);
        auto keyword = [&](const char *name) { fn.GetSignature().AddKeywordOnly(Identifier(name), LogicalType::ANY, Value()); };
        if (list) keyword(list);
        for (auto name : {"name", "record", "field"}) keyword(name);
        for (auto name : {"threshold", "low", "high", "top", "yes_means", "no_means", "choices_field", "none_of_the_above", "unit"})
            if (HasArgument(function, name)) keyword(name);
        if (function == "choose") keyword("choices_column");
        // A function whose answers have names takes a description for each.
        for (auto named : {"choices", "labels", "levels"})
            if (HasArgument(function, named)) keyword("descriptions");
        if (function != "filter") keyword("raise_if_failed");
        fn.bind_operator = Bind; fn.init_global = Init;
        fn.init_local = [](ExecutionContext &, TableFunctionInitInput &, GlobalTableFunctionState *) -> unique_ptr<LocalTableFunctionState> {
            return make_uniq<LocalInvocation>();
        };
        fn.in_out_function = Run; fn.in_out_function_final = Final;
        CreateTableFunctionInfo info(std::move(fn));
        FunctionDescription description;
        description.description = FunctionHelp(function);
        description.examples.push_back(FunctionExample(function));
        info.descriptions.push_back(std::move(description));
        loader.RegisterFunction(std::move(info));
    }
    CreateTableFunctionInfo call(TableFunction(Identifier("thinkthen_call"), {LogicalType::VARCHAR}, CallScan, CallBind, CallInit));
    FunctionDescription help;
    help.description = "Run any operation the library offers, from a request written as JSON, and give each result as JSON.";
    help.examples.push_back("SELECT result FROM thinkthen_call('{\"operation\": \"describe\"}')");
    call.descriptions.push_back(std::move(help));
    loader.RegisterFunction(std::move(call));
    TableFunction run_fn(Identifier("thinkthen_run"), {LogicalTypeId::TABLE, LogicalTypeId::VARCHAR}, nullptr);
    run_fn.GetSignature().AddKeywordOnly(Identifier("record"), LogicalType::ANY, Value());
    run_fn.GetSignature().AddKeywordOnly(Identifier("distinct_mode"), LogicalType::ANY, Value());
    run_fn.GetSignature().AddKeywordOnly(Identifier("max_asks_per_record"), LogicalType::ANY, Value());
    run_fn.GetSignature().AddKeywordOnly(Identifier("raise_if_failed"), LogicalType::ANY, Value());
    run_fn.bind_operator = BindRun;
    run_fn.init_global = Init;
    run_fn.init_local = [](ExecutionContext &, TableFunctionInitInput &, GlobalTableFunctionState *) -> unique_ptr<LocalTableFunctionState> {
        return make_uniq<LocalInvocation>();
    };
    run_fn.in_out_function = Run;
    run_fn.in_out_function_final = Final;
    CreateTableFunctionInfo run_info(std::move(run_fn));
    FunctionDescription run_help;
    run_help.description = "Run a lock-verified Tier 1 routine from THINKTHEN_SQL_ROUTINES with native typed output columns.";
    run_help.examples.push_back("SELECT item_id, answer, status FROM thinkthen_run((SELECT id AS item_id, body AS record FROM notes), 'std:dq/phi-leak', distinct_mode := true)");
    run_info.descriptions.push_back(std::move(run_help));
    loader.RegisterFunction(std::move(run_info));
#ifdef THINKTHEN_TEST_BUILD
    loader.RegisterFunction(ScalarFunction(Identifier("thinkthen_test_held_chunks"), vector<LogicalType>(), LogicalType::BIGINT, HeldPeak));
#endif
}
} // namespace
extern "C" {
DUCKDB_CPP_EXTENSION_ENTRY(thinkthen, loader) { Load(loader); }
}
