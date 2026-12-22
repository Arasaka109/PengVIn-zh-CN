#pragma once
#include <vulkan/vulkan.h>
#include <algorithm>
#include <cstdint>
#include <initializer_list>
#include <stdexcept>
#include <vector>

namespace rr {
struct Cells {
    uint32_t width, height, reach, span, turned, first, stride;
};

struct Gate {
    enum Op : uint32_t {
        EntryPoint = 15, ExecutionMode = 16, TypeVoid = 19, TypeBool = 20, TypeInt = 21, TypeVector = 23,
        TypeRuntimeArray = 29, TypeStruct = 30, TypePointer = 32, TypeFunction = 33, Constant = 43, Function = 54,
        FunctionEnd = 56, FunctionCall = 57, Variable = 59, Load = 61, AccessChain = 65, Decorate = 71,
        MemberDecorate = 72, CompositeExtract = 81, IAdd = 128, IMul = 132, Select = 169, INotEqual = 171,
        ShiftRight = 194, BitwiseOr = 197, BitwiseAnd = 199, SelectionMerge = 247, Label = 248, Branch = 249,
        BranchConditional = 250, Return = 253, ExecutionModeId = 331,
    };
    enum Storage : uint32_t { Input = 1, PushConstant = 9, StorageBuffer = 12 };

    std::vector<uint32_t> words, notes, globals, body;
    size_t types{}, functions{};

    static void put(std::vector<uint32_t> &to, Op op, std::initializer_list<uint32_t> operands) {
        to.push_back(uint32_t(operands.size() + 1) << 16 | op);
        to.insert(to.end(), operands);
    }
    template <class F> void each(const std::vector<uint32_t> &in, size_t from, F body) const {
        for (size_t at = from; at < in.size(); at += in[at] >> 16) {
            if (!(in[at] >> 16) || at + (in[at] >> 16) > in.size()) throw std::runtime_error("Malformed denoiser shader");
            body(at, in[at] & 0xffff);
        }
    }
    uint32_t fresh() { return words[3]++; }
    uint32_t type(Op op, std::initializer_list<uint32_t> operands) {
        uint32_t found{};
        const auto look = [&](const std::vector<uint32_t> &in, size_t from) {
            each(in, from, [&](size_t at, uint32_t code) {
                if (!found && code == op && in[at] >> 16 == operands.size() + 2 &&
                    std::equal(operands.begin(), operands.end(), in.begin() + at + 2))
                    found = in[at + 1];
            });
        };
        look(words, 5);
        look(globals, 0);
        if (found) return found;
        found = fresh();
        globals.push_back(uint32_t(operands.size() + 2) << 16 | op);
        globals.push_back(found);
        globals.insert(globals.end(), operands);
        return found;
    }
    uint32_t declare(Op op, uint32_t kind, std::initializer_list<uint32_t> operands) {
        const uint32_t id = fresh();
        globals.push_back(uint32_t(operands.size() + 3) << 16 | op);
        globals.insert(globals.end(), {kind, id});
        globals.insert(globals.end(), operands);
        return id;
    }
    uint32_t emit(Op op, uint32_t kind, std::initializer_list<uint32_t> operands) {
        const uint32_t id = fresh();
        body.push_back(uint32_t(operands.size() + 3) << 16 | op);
        body.insert(body.end(), {kind, id});
        body.insert(body.end(), operands);
        return id;
    }

    std::vector<uint32_t> close(const uint32_t *code, size_t count, uint32_t binding) {
        words.assign(code, code + count);
        size_t entry{};
        uint32_t group{};
        each(words, 5, [&](size_t at, uint32_t op) {
            if (op == EntryPoint) entry = at;
            if (op == Decorate && words[at] >> 16 == 4 && words[at + 2] == 11 && words[at + 3] == 26) group = words[at + 1];
            if (!types && op >= TypeVoid && op <= Variable) types = at;
            if (!functions && op == Function) functions = at;
        });
        if (words[1] < 0x10400 || !entry || !types || !functions) throw std::runtime_error("Unexpected denoiser shader");
        const uint32_t main = words[entry + 2], wrapper = fresh();
        const uint32_t none = type(TypeVoid, {}), boolean = type(TypeBool, {}), number = type(TypeInt, {32, 0});
        const uint32_t triple = type(TypeVector, {number, 3}), call = type(TypeFunction, {none});
        std::vector<uint32_t> added;
        if (!group) {
            group = declare(Variable, type(TypePointer, {Input, triple}), {Input});
            put(notes, Decorate, {group, 11, 26});
            added.push_back(group);
        }
        const auto block = [&](uint32_t content, Storage storage) {
            put(notes, Decorate, {content, 2});
            const uint32_t variable = declare(Variable, type(TypePointer, {storage, content}), {storage});
            added.push_back(variable);
            return variable;
        };
        const uint32_t list = fresh(), mask = fresh(), cells = fresh();
        put(globals, TypeRuntimeArray, {list, number});
        put(notes, Decorate, {list, 6, 4});
        put(globals, TypeStruct, {mask, list});
        put(notes, MemberDecorate, {mask, 0, 35, 0});
        put(notes, MemberDecorate, {mask, 0, 24});
        put(globals, TypeStruct, {cells, number, number, number, number, number, number, number});
        for (uint32_t i = 0; i < sizeof(Cells) / 4; ++i) put(notes, MemberDecorate, {cells, i, 35, i * 4});
        const uint32_t bits = block(mask, StorageBuffer), constants = block(cells, PushConstant);
        put(notes, Decorate, {bits, 34, 0});
        put(notes, Decorate, {bits, 33, binding});
        const uint32_t bitPointer = type(TypePointer, {StorageBuffer, number}), cellPointer = type(TypePointer, {PushConstant, number});
        uint32_t literal[32]{};
        const auto constant = [&](uint32_t value) {
            return literal[value] ? literal[value] : literal[value] = declare(Constant, number, {value});
        };
        const auto cell = [&](uint32_t i) {
            return emit(Load, number, {emit(AccessChain, cellPointer, {constants, constant(i)})});
        };

        put(body, Function, {none, wrapper, 0, call});
        put(body, Label, {fresh()});
        const uint32_t place = emit(Load, triple, {group});
        const uint32_t x = emit(CompositeExtract, number, {place, 0}), y = emit(CompositeExtract, number, {place, 1});
        const uint32_t turned = emit(INotEqual, boolean, {cell(4), constant(0)});
        const uint32_t column = emit(ShiftRight, number, {emit(IMul, number, {emit(Select, number, {turned, y, x}), cell(0)}), constant(4)});
        const uint32_t top = emit(IMul, number, {emit(Select, number, {turned, x, y}), cell(1)});
        const uint32_t word = emit(IAdd, number, {emit(ShiftRight, number, {column, constant(5)}), cell(5)});
        const auto row = [&](uint32_t line) {
            const uint32_t at = emit(IMul, number, {emit(ShiftRight, number, {line, constant(3)}), cell(6)});
            return emit(Load, number, {emit(AccessChain, bitPointer, {bits, constant(0), emit(IAdd, number, {at, word})})});
        };
        const uint32_t both = emit(BitwiseOr, number, {row(top), row(emit(IAdd, number, {top, cell(2)}))});
        const uint32_t shifted = emit(ShiftRight, number, {both, emit(BitwiseAnd, number, {column, constant(31)})});
        const uint32_t open = emit(INotEqual, boolean, {emit(BitwiseAnd, number, {shifted, cell(3)}), constant(0)});
        const uint32_t inside = fresh(), end = fresh();
        put(body, SelectionMerge, {end, 0});
        put(body, BranchConditional, {open, inside, end});
        put(body, Label, {inside});
        emit(FunctionCall, none, {main});
        put(body, Branch, {end});
        put(body, Label, {end});
        put(body, Return, {});
        put(body, FunctionEnd, {});

        each(words, 5, [&](size_t at, uint32_t op) {
            if ((op == ExecutionMode || op == ExecutionModeId) && words[at + 1] == main) words[at + 1] = wrapper;
        });
        words[entry + 2] = wrapper;
        words.insert(words.end(), body.begin(), body.end());
        words.insert(words.begin() + functions, globals.begin(), globals.end());
        words.insert(words.begin() + types, notes.begin(), notes.end());
        const uint32_t size = words[entry] >> 16;
        words[entry] += uint32_t(added.size()) << 16;
        words.insert(words.begin() + entry + size, added.begin(), added.end());
        return std::move(words);
    }
};
}
