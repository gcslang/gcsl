#include "tree_sitter/alloc.h"
#include "tree_sitter/parser.h"

#include <string.h>

enum Token {
    STRING_TAG,
    RAW_STRING_TAG,
    STRING_OPEN,
    RAW_STRING_OPEN,
    STRING_CONTENT,
    ESCAPE_SEQUENCE,
    INTERPOLATION_OPEN,
    STRING_CLOSE,
    TYPE_KEYWORD,
    IMPL_KEYWORD,
    TRAIT_KEYWORD,
    IMPORT_KEYWORD,
    DEFAULT_KEYWORD,
    EXTERN_KEYWORD,
    STATIC_KEYWORD,
    DEFKIND_KEYWORD,
    PROPERTY_KEYWORD,
    REPEATED_KEYWORD,
    RECOVERING,
};

// The low bit is the raw flag. The other bits give the quote count.
// The usual one-quote and three-quote strings take one byte per frame.
enum { FRAME_LIMIT = TREE_SITTER_SERIALIZATION_BUFFER_SIZE };

typedef struct {
    uint32_t quotes;
    bool raw;
} Frame;

typedef struct {
    unsigned depth;
    unsigned bytes;
    Frame frames[FRAME_LIMIT];
} Scanner;

void *tree_sitter_gcsl2_external_scanner_create(void) {
    return ts_calloc(1, sizeof(Scanner));
}

void tree_sitter_gcsl2_external_scanner_destroy(void *payload) {
    ts_free(payload);
}

static uint64_t pack_frame(Frame frame) {
    return ((uint64_t)frame.quotes << 1) | frame.raw;
}

static unsigned frame_bytes(Frame frame) {
    unsigned bytes = 1;
    for (uint64_t value = pack_frame(frame); value >= 128; value >>= 7) {
        bytes++;
    }
    return bytes;
}

unsigned tree_sitter_gcsl2_external_scanner_serialize(void *payload, char *buffer) {
    const Scanner *scanner = payload;
    unsigned offset = 0;
    for (unsigned i = 0; i < scanner->depth; i++) {
        uint64_t value = pack_frame(scanner->frames[i]);
        while (value >= 128) {
            buffer[offset++] = (char)((value & 127) | 128);
            value >>= 7;
        }
        buffer[offset++] = (char)value;
    }
    return offset;
}

void tree_sitter_gcsl2_external_scanner_deserialize(void *payload, const char *buffer,
                                                   unsigned length) {
    Scanner *scanner = payload;
    scanner->depth = 0;
    scanner->bytes = 0;
    unsigned shift = 0;
    uint64_t value = 0;
    for (unsigned i = 0; i < length && i < FRAME_LIMIT; i++) {
        unsigned byte = (unsigned char)buffer[i];
        value |= (uint64_t)(byte & 127) << shift;
        if (byte < 128) {
            scanner->frames[scanner->depth++] = (Frame){(uint32_t)(value >> 1), (value & 1) != 0};
            scanner->bytes = i + 1;
            value = 0;
            shift = 0;
        } else if (shift < 28) {
            shift += 7;
        } else {
            break;
        }
    }
}

static bool starts_name(int32_t character) {
    return (character >= 'a' && character <= 'z') ||
           (character >= 'A' && character <= 'Z') || character == '_';
}

static bool in_name(int32_t character) {
    return starts_name(character) || (character >= '0' && character <= '9') ||
           character == '+' || character == '-';
}

static bool skips_in_code(int32_t character) {
    return character == ' ' || character == '\t' || character == '\v' || character == '\f' ||
           character == 0x85 || character == 0xa0 || character == 0x1680 ||
           (character >= 0x2000 && character <= 0x200a) || character == 0x2028 ||
           character == 0x2029 || character == 0x202f || character == 0x205f || character == 0x3000;
}

static bool skip_code_space(TSLexer *lexer) {
    bool separated = skips_in_code(lexer->lookahead);
    while (skips_in_code(lexer->lookahead)) {
        lexer->advance(lexer, false);
    }
    return separated;
}

static unsigned read_word(TSLexer *lexer, char *word, unsigned capacity) {
    unsigned size = 0;
    while (in_name(lexer->lookahead)) {
        if (size < capacity) {
            word[size++] = (char)lexer->lookahead;
        }
        lexer->advance(lexer, false);
    }
    return size;
}

static bool follows_impl(TSLexer *lexer) {
    bool separated = skip_code_space(lexer);
    int32_t next = lexer->lookahead;
    return starts_name(next) || next == '`' || (!separated && next == '<') ||
           (separated && (next == '{' || next == '(' || next == '['));
}

static bool read_name(TSLexer *lexer, char *word, unsigned capacity) {
    if (starts_name(lexer->lookahead)) {
        read_word(lexer, word, capacity);
        return true;
    }
    if (lexer->lookahead != '`') {
        return false;
    }
    lexer->advance(lexer, false);
    while (lexer->lookahead != '`' && lexer->lookahead != '\n' &&
           lexer->lookahead != '\r' && !lexer->eof(lexer)) {
        lexer->advance(lexer, false);
    }
    if (lexer->lookahead == '`') {
        lexer->advance(lexer, false);
    }
    return true;
}

static bool follows_property(TSLexer *lexer) {
    char name[10] = {0};
    if (!read_name(lexer, name, sizeof(name) - 1)) {
        return false;
    }
    skip_code_space(lexer);
    if (strcmp(name, "repeated") == 0) {
        read_name(lexer, name, sizeof(name) - 1);
        skip_code_space(lexer);
    }
    int32_t next = lexer->lookahead;
    return next == '(' || next == '<' || next == ';' || next == '#' ||
           next == '\n' || next == '\r' || lexer->eof(lexer);
}

static bool scan_word(TSLexer *lexer, const bool *valid) {
    const char *const keywords[] = {
        "true", "false", "and", "or", "not", "let", "mut", "if", "else", "for", "in", "while",
        "match", "break", "continue", "is", "none", "fn", "return", "this", "typeof", "try",
        "catch", "throw", "abort", "assert",
    };
    char word[9] = {0};
    unsigned size = read_word(lexer, word, sizeof(word));
    lexer->mark_end(lexer);
    if (lexer->lookahead == '"') {
        if (size < sizeof(word)) {
            for (unsigned i = 0; i < sizeof(keywords) / sizeof(*keywords); i++) {
                if (strcmp(word, keywords[i]) == 0) {
                    return false;
                }
            }
        }
        enum Token tag = size == 1 && word[0] == 'r' ? RAW_STRING_TAG : STRING_TAG;
        if (!valid[tag]) {
            return false;
        }
        lexer->result_symbol = tag;
        return true;
    }
    if (size == sizeof(word)) {
        return false;
    }

    if (strcmp(word, "type") != 0 && strcmp(word, "impl") != 0 && strcmp(word, "trait") != 0 &&
        strcmp(word, "import") != 0 && strcmp(word, "export") != 0 &&
        strcmp(word, "defkind") != 0 && strcmp(word, "property") != 0 &&
        strcmp(word, "repeated") != 0 && strcmp(word, "extern") != 0 &&
        strcmp(word, "default") != 0 && strcmp(word, "static") != 0) {
        return false;
    }
    if (valid[IMPL_KEYWORD] && strcmp(word, "impl") == 0 && follows_impl(lexer)) {
        lexer->result_symbol = IMPL_KEYWORD;
        return true;
    }
    bool separated = skip_code_space(lexer);
    int32_t next = lexer->lookahead;
    bool name = starts_name(next) || next == '`';
    if (name && valid[TYPE_KEYWORD] && strcmp(word, "type") == 0) {
        lexer->result_symbol = TYPE_KEYWORD;
    } else if (next == '{' && valid[TRAIT_KEYWORD] && strcmp(word, "trait") == 0) {
        lexer->result_symbol = TRAIT_KEYWORD;
    } else if (separated && valid[IMPORT_KEYWORD] && (name || next == '*' || next == '"') &&
               (strcmp(word, "import") == 0 || strcmp(word, "export") == 0)) {
        lexer->result_symbol = IMPORT_KEYWORD;
    } else if (name && valid[DEFKIND_KEYWORD] && strcmp(word, "defkind") == 0) {
        lexer->result_symbol = DEFKIND_KEYWORD;
    } else if (name && valid[REPEATED_KEYWORD] && strcmp(word, "repeated") == 0) {
        lexer->result_symbol = REPEATED_KEYWORD;
    } else if (valid[PROPERTY_KEYWORD] && strcmp(word, "property") == 0 && follows_property(lexer)) {
        lexer->result_symbol = PROPERTY_KEYWORD;
    } else if (separated && next == '"' && valid[EXTERN_KEYWORD] && strcmp(word, "extern") == 0) {
        lexer->result_symbol = EXTERN_KEYWORD;
    } else if (name && (strcmp(word, "default") == 0 || strcmp(word, "extern") == 0 ||
                        strcmp(word, "static") == 0)) {
        char following[9] = {0};
        read_name(lexer, following, sizeof(following) - 1);
        if (valid[DEFAULT_KEYWORD] && strcmp(word, "default") == 0 &&
            strcmp(following, "impl") == 0 && follows_impl(lexer)) {
            lexer->result_symbol = DEFAULT_KEYWORD;
        } else if (valid[EXTERN_KEYWORD] && strcmp(word, "extern") == 0 &&
                   (strcmp(following, "fn") == 0 ||
                    (strcmp(following, "type") == 0 && skip_code_space(lexer) &&
                     (starts_name(lexer->lookahead) || lexer->lookahead == '`')))) {
            lexer->result_symbol = EXTERN_KEYWORD;
        } else if (valid[STATIC_KEYWORD] && strcmp(word, "static") == 0) {
            skip_code_space(lexer);
            if (strcmp(following, "fn") != 0 && lexer->lookahead != '=' &&
                lexer->lookahead != ':') {
                return false;
            }
            lexer->result_symbol = STATIC_KEYWORD;
        } else {
            return false;
        }
    } else {
        return false;
    }
    return true;
}

static bool open_string(Scanner *scanner, TSLexer *lexer, const bool *valid) {
    if (scanner->depth == FRAME_LIMIT) {
        return false;
    }
    bool raw = valid[RAW_STRING_OPEN];
    lexer->advance(lexer, false);
    lexer->mark_end(lexer);
    uint32_t quotes = 1;
    while (lexer->lookahead == '"') {
        lexer->advance(lexer, false);
        quotes++;
    }
    // Two quotes are a single opener followed by a closer.
    if (quotes == 2) {
        quotes = 1;
    } else {
        lexer->mark_end(lexer);
    }
    Frame frame = {quotes, raw};
    unsigned bytes = frame_bytes(frame);
    if (scanner->bytes + bytes > TREE_SITTER_SERIALIZATION_BUFFER_SIZE) {
        return false;
    }
    scanner->frames[scanner->depth++] = frame;
    scanner->bytes += bytes;
    lexer->result_symbol = raw ? RAW_STRING_OPEN : STRING_OPEN;
    return true;
}

static void scan_escape(TSLexer *lexer) {
    lexer->advance(lexer, false);
    if (lexer->eof(lexer)) {
        return;
    }
    int32_t character = lexer->lookahead;
    lexer->advance(lexer, false);
    if (character == 'u' && lexer->lookahead == '{') {
        lexer->advance(lexer, false);
        while (!lexer->eof(lexer) && lexer->lookahead != '}' && lexer->lookahead != '"' &&
               lexer->lookahead != '\n' && lexer->lookahead != '\r') {
            lexer->advance(lexer, false);
        }
        if (lexer->lookahead == '}') {
            lexer->advance(lexer, false);
        }
    } else if (character == '\r' && lexer->lookahead == '\n') {
        lexer->advance(lexer, false);
    }
}

static bool scan_text(Scanner *scanner, TSLexer *lexer, const bool *valid) {
    const Frame *frame = &scanner->frames[scanner->depth - 1];
    bool content = false;
    while (!lexer->eof(lexer)) {
        if (lexer->lookahead == '"') {
            uint32_t run = 0;
            do {
                lexer->advance(lexer, false);
                run++;
            } while (frame->quotes != 1 && lexer->lookahead == '"');
            if (run >= frame->quotes) {
                if (content) {
                    break;
                }
                if (!valid[STRING_CLOSE]) {
                    return false;
                }
                lexer->mark_end(lexer);
                lexer->result_symbol = STRING_CLOSE;
                scanner->bytes -= frame_bytes(*frame);
                scanner->depth--;
                return true;
            }
        } else if (!frame->raw && lexer->lookahead == '{') {
            lexer->advance(lexer, false);
            if (lexer->lookahead != '{') {
                if (content) {
                    break;
                }
                if (!valid[INTERPOLATION_OPEN]) {
                    return false;
                }
                lexer->mark_end(lexer);
                lexer->result_symbol = INTERPOLATION_OPEN;
                return true;
            }
            lexer->advance(lexer, false);
        } else if (!frame->raw && lexer->lookahead == '\\') {
            if (content) {
                break;
            }
            if (!valid[ESCAPE_SEQUENCE]) {
                return false;
            }
            scan_escape(lexer);
            lexer->mark_end(lexer);
            lexer->result_symbol = ESCAPE_SEQUENCE;
            return true;
        } else {
            lexer->advance(lexer, false);
        }
        lexer->mark_end(lexer);
        content = true;
    }
    lexer->result_symbol = STRING_CONTENT;
    return content && valid[STRING_CONTENT];
}

bool tree_sitter_gcsl2_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid) {
    Scanner *scanner = payload;
    if (valid[RECOVERING]) {
        return false;
    }
    if (scanner->depth && (valid[STRING_CONTENT] || valid[STRING_CLOSE])) {
        return scan_text(scanner, lexer, valid);
    }
    while (skips_in_code(lexer->lookahead)) {
        lexer->advance(lexer, true);
    }
    if (lexer->lookahead == '"' && (valid[STRING_OPEN] || valid[RAW_STRING_OPEN])) {
        return open_string(scanner, lexer, valid);
    }
    if (starts_name(lexer->lookahead) &&
        (valid[STRING_TAG] || valid[RAW_STRING_TAG] || valid[TYPE_KEYWORD] ||
         valid[IMPL_KEYWORD] || valid[TRAIT_KEYWORD] || valid[IMPORT_KEYWORD] ||
         valid[DEFAULT_KEYWORD] || valid[EXTERN_KEYWORD] || valid[STATIC_KEYWORD] ||
         valid[DEFKIND_KEYWORD] || valid[PROPERTY_KEYWORD] || valid[REPEATED_KEYWORD])) {
        return scan_word(lexer, valid);
    }
    return false;
}
