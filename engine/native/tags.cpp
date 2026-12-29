// Mothtune tag shim: a small C interface over TagLib 2.x.
//
// TagLib's unified PropertyMap / complexProperties API gives one code path for
// every format (ID3v2, Vorbis comments, MP4 atoms, APE, ASF, DSF/DSDIFF ...).
// Fields TagLib cannot express as properties ("unsupported data") are never
// touched, so unknown metadata is preserved on save.
#include <taglib/fileref.h>
#include <taglib/tpropertymap.h>
#include <taglib/tvariant.h>
#include <taglib/tfile.h>
#include <taglib/audioproperties.h>
#include <cstring>
#include <cstdlib>
#include <string>
#include <cstdio>
#ifdef _WIN32
#include <windows.h>
#endif

using namespace TagLib;

namespace {

#ifdef _WIN32
std::wstring widen(const char *utf8) {
    int n = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, nullptr, 0);
    std::wstring w(n, 0);
    MultiByteToWideChar(CP_UTF8, 0, utf8, -1, &w[0], n);
    return w;
}
#define FNAME(p) FileName(widen(p).c_str())
#else
#define FNAME(p) FileName(p)
#endif

void json_str(std::string &o, const std::string &s) {
    o += '"';
    for (unsigned char c : s) {
        switch (c) {
        case '"': o += "\\\""; break;
        case '\\': o += "\\\\"; break;
        case '\n': o += "\\n"; break;
        case '\r': o += "\\r"; break;
        case '\t': o += "\\t"; break;
        default:
            if (c < 0x20) { char b[8]; snprintf(b, sizeof b, "\\u%04x", c); o += b; }
            else o += (char)c;
        }
    }
    o += '"';
}

char *dup(const std::string &s) {
    char *r = (char *)malloc(s.size() + 1);
    memcpy(r, s.data(), s.size());
    r[s.size()] = 0;
    return r;
}

struct WriteHandle {
    FileRef ref;
    PropertyMap props;
    bool props_dirty = false;
    bool pics_dirty = false;
    List<VariantMap> pics;
    explicit WriteHandle(const char *p) : ref(FNAME(p), false) {}
};

} // namespace

extern "C" {

void nt_free(void *p) { free(p); }

// Returns a JSON document describing the file's tags; caller frees with nt_free.
char *nt_read(const char *path) {
    std::string o;
    FileRef f(FNAME(path), true, AudioProperties::Average);
    if (f.isNull() || !f.file() || !f.file()->isValid()) {
        return dup("{\"ok\":false}");
    }
    o += "{\"ok\":true,\"props\":{";
    PropertyMap pm = f.properties();
    bool first = true;
    for (auto it = pm.begin(); it != pm.end(); ++it) {
        if (!first) o += ',';
        first = false;
        json_str(o, it->first.to8Bit(true));
        o += ":[";
        bool f2 = true;
        for (const auto &v : it->second) {
            if (!f2) o += ',';
            f2 = false;
            json_str(o, v.to8Bit(true));
        }
        o += ']';
    }
    o += "},\"unsupported\":[";
    first = true;
    for (const auto &u : pm.unsupportedData()) {
        if (!first) o += ',';
        first = false;
        json_str(o, u.to8Bit(true));
    }
    o += "],\"pictures\":[";
    List<VariantMap> pics = f.complexProperties("PICTURE");
    first = true;
    for (const auto &p : pics) {
        if (!first) o += ',';
        first = false;
        o += "{\"mime\":";
        json_str(o, p.value("mimeType").toString().to8Bit(true));
        o += ",\"type\":";
        json_str(o, p.value("pictureType").toString().to8Bit(true));
        o += ",\"description\":";
        json_str(o, p.value("description").toString().to8Bit(true));
        o += ",\"size\":" + std::to_string(p.value("data").toByteVector().size()) + "}";
    }
    o += "]";
    if (auto *ap = f.audioProperties()) {
        o += ",\"audio\":{\"length_ms\":" + std::to_string(ap->lengthInMilliseconds()) +
             ",\"bitrate\":" + std::to_string(ap->bitrate()) +
             ",\"sample_rate\":" + std::to_string(ap->sampleRate()) +
             ",\"channels\":" + std::to_string(ap->channels()) + "}";
    }
    o += "}";
    return dup(o);
}

// Copies picture #index into a malloc'd buffer. Returns length or -1.
long nt_picture(const char *path, int index, unsigned char **data, char *mime, int mimelen) {
    FileRef f(FNAME(path), false);
    if (f.isNull()) return -1;
    List<VariantMap> pics = f.complexProperties("PICTURE");
    if (index < 0 || index >= (int)pics.size()) return -1;
    const VariantMap &p = pics[index];
    ByteVector bv = p.value("data").toByteVector();
    *data = (unsigned char *)malloc(bv.size() ? bv.size() : 1);
    memcpy(*data, bv.data(), bv.size());
    snprintf(mime, mimelen, "%s", p.value("mimeType").toString().to8Bit(true).c_str());
    return (long)bv.size();
}

void *nt_open_write(const char *path) {
    auto *h = new WriteHandle(path);
    if (h->ref.isNull() || !h->ref.file()->isValid()) {
        delete h;
        return nullptr;
    }
    h->props = h->ref.properties();
    h->pics = h->ref.complexProperties("PICTURE");
    return h;
}

// Replace the values of one key; n == 0 removes the key.
void nt_set(void *hp, const char *key, const char **values, int n) {
    auto *h = (WriteHandle *)hp;
    String k(key, String::UTF8);
    if (n <= 0) {
        h->props.erase(k);
    } else {
        StringList sl;
        for (int i = 0; i < n; i++) sl.append(String(values[i], String::UTF8));
        h->props.replace(k, sl);
    }
    h->props_dirty = true;
}

// Start a new picture list (the existing pictures are replaced on save).
void nt_pictures_begin(void *hp) {
    auto *h = (WriteHandle *)hp;
    h->pics.clear();
    h->pics_dirty = true;
}

void nt_add_picture(void *hp, const unsigned char *data, long len, const char *mime, const char *type, const char *desc) {
    auto *h = (WriteHandle *)hp;
    VariantMap m;
    m.insert("data", ByteVector((const char *)data, (unsigned int)len));
    m.insert("mimeType", String(mime, String::UTF8));
    m.insert("pictureType", String(type, String::UTF8));
    m.insert("description", String(desc, String::UTF8));
    h->pics.append(m);
    h->pics_dirty = true;
}

// Returns a JSON document {"ok":bool,"rejected":[keys TagLib could not store]}
char *nt_save(void *hp) {
    auto *h = (WriteHandle *)hp;
    std::string o = "{\"ok\":";
    std::string rejected;
    if (h->props_dirty) {
        PropertyMap bad = h->ref.setProperties(h->props);
        bool first = true;
        for (auto it = bad.begin(); it != bad.end(); ++it) {
            if (!first) rejected += ',';
            first = false;
            json_str(rejected, it->first.to8Bit(true));
        }
    }
    bool picsOk = true;
    if (h->pics_dirty) picsOk = h->ref.setComplexProperties("PICTURE", h->pics);
    bool ok = h->ref.save();
    o += (ok ? "true" : "false");
    o += ",\"pictures_ok\":";
    o += (picsOk ? "true" : "false");
    o += ",\"rejected\":[" + rejected + "]}";
    return dup(o);
}

void nt_close_write(void *hp) { delete (WriteHandle *)hp; }

} // extern "C"
