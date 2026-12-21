// Repackage encoded results only. No temporary movie is created by capture,
// playback or rendering. The caller checks this export before publishing it.
#include "codec.h"

#include <windows.h>
#include <shlwapi.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <wrl/client.h>
#include <memory>
#include <string>
#include <vector>

extern "C" int hhh_avcc_size(const uint8_t *, size_t, uint32_t *, uint32_t *);

using Microsoft::WRL::ComPtr;

namespace {
void check(HRESULT hr) {
    if (FAILED(hr)) throw hr;
}

// Both writer and inspector are scoped to a call on the export worker.
struct Media {
    HRESULT com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool started = false;
    void start() {
        if (com != RPC_E_CHANGED_MODE) check(com);
        check(MFStartup(MF_VERSION, MFSTARTUP_LITE));
        started = true;
    }
    ~Media() {
        if (started) MFShutdown();
        if (SUCCEEDED(com)) CoUninitialize();
    }
};

ComPtr<IMFByteStream> file(const char *path, IStream **created) {
    const int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, nullptr, 0);
    if (!n) throw E_INVALIDARG;
    std::wstring name(n, 0);
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, name.data(), n))
        throw E_INVALIDARG;
    ComPtr<IMFByteStream> bytes;
    if (created) {
        // Hold the same file exclusively through finalization and scrubbing.
        check(SHCreateStreamOnFileEx(name.c_str(), STGM_READWRITE | STGM_SHARE_EXCLUSIVE |
                                      STGM_FAILIFTHERE, FILE_ATTRIBUTE_NORMAL, TRUE, nullptr, created));
        check(MFCreateMFByteStreamOnStream(*created, &bytes));
    } else {
        check(MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST,
                           MF_FILEFLAGS_NONE, name.c_str(), &bytes));
    }
    return bytes;
}

// MF's H.264 sink expects both the sequence header and the samples in Annex B.
std::vector<uint8_t> sequence(const uint8_t *avcc, size_t len) {
    if (len < 7 || avcc[0] != 1 || (avcc[4] & 3) != 3) throw E_INVALIDARG;
    std::vector<uint8_t> out;
    size_t at = 5;
    for (int type : {7, 8}) {
        if (at >= len) throw E_INVALIDARG;
        const auto count = avcc[at++] & (type == 7 ? 31 : 255);
        if (!count) throw E_INVALIDARG;
        for (int i = 0; i < count; ++i) {
            if (len - at < 2) throw E_INVALIDARG;
            const size_t size = avcc[at] * 256 + avcc[at + 1];
            at += 2;
            if (!size || size > len - at || (avcc[at] & 31) != type) throw E_INVALIDARG;
            out.insert(out.end(), {0, 0, 0, 1});
            out.insert(out.end(), avcc + at, avcc + at + size);
            at += size;
        }
    }
    return out;
}

bool annex_b(BYTE *out, const uint8_t *data, size_t len) {
    for (size_t at = 0; at < len;) {
        if (len - at < 4) return false;
        const size_t size = (size_t(data[at]) << 24) | (data[at + 1] << 16)
                          | (data[at + 2] << 8) | data[at + 3];
        if (!size || size > len - at - 4) return false;
        memcpy(out + at, "\0\0\0\1", 4);
        at += 4;
        memcpy(out + at, data + at, size);
        at += size;
    }
    return true;
}

// The system muxer adds a Windows version UUID, user data and creation times
// even when passed no metadata. Erase them without moving media offsets.
// Inspect only the fixed container hierarchy produced by this sink.
void scrub(IStream *file, uint64_t at, uint64_t end, unsigned depth) {
    auto seek = [file](uint64_t pos) {
        LARGE_INTEGER offset{};
        offset.QuadPart = LONGLONG(pos);
        check(file->Seek(offset, STREAM_SEEK_SET, nullptr));
    };
    auto read = [file](void *dst, ULONG bytes) {
        ULONG n = 0;
        check(file->Read(dst, bytes, &n));
        if (n != bytes) throw E_FAIL;
    };
    auto write = [file](const void *src, ULONG bytes) {
        ULONG n = 0;
        check(file->Write(src, bytes, &n));
        if (n != bytes) throw E_FAIL;
    };
    while (at < end) {
        if (end - at < 8) throw E_FAIL;
        seek(at);
        uint32_t shortSize;
        char name[5]{};
        read(&shortSize, 4);
        read(name, 4);
        uint64_t size = _byteswap_ulong(shortSize);
        uint64_t header = 8;
        if (size == 1) {
            read(&size, 8);
            size = _byteswap_uint64(size);
            header = 16;
        }
        if (size < header || size > end - at) throw E_FAIL;
        const auto is = [&](const char *kind) { return !memcmp(name, kind, 4); };
        if (is("uuid") || is("udta") || is("meta")) {
            seek(at + 4);
            write("free", 4);
            seek(at + header);
            BYTE zero[512]{};
            for (uint64_t left = size - header; left;) {
                const ULONG n = left > sizeof(zero) ? sizeof(zero) : ULONG(left);
                write(zero, n);
                left -= n;
            }
        } else if (is("mvhd") || is("tkhd") || is("mdhd")) {
            BYTE version = 0;
            read(&version, 1);
            if (version > 1 || size - header < (version ? 20u : 12u)) throw E_FAIL;
            seek(at + header + 4);
            BYTE zero[16]{};
            write(zero, version ? 16 : 8);
        } else if (depth < 3 && (is("moov") || is("trak") || is("mdia"))) {
            scrub(file, at + header, at + size, depth + 1);
        }
        at += size;
    }
}
} // namespace

struct hhh_mp4 {
    Media media;
    ComPtr<IStream> target;
    ComPtr<IMFSinkWriter> writer;
    DWORD stream = 0;
    int64_t last = -1;
};

hhh_mp4 *hhh_mp4_new(const char *path, const uint8_t *avcc, size_t len) try {
    uint32_t w = 0, h = 0;
    if (!hhh_avcc_size(avcc, len, &w, &h)) return nullptr;
    const auto header = sequence(avcc, len);
    auto out = std::make_unique<hhh_mp4>();
    out->media.start();
    ComPtr<IMFMediaType> type;
    check(MFCreateMediaType(&type));
    check(type->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
    check(type->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264));
    check(MFSetAttributeRatio(type.Get(), MF_MT_FRAME_RATE, 30, 1));
    check(MFSetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, w, h));
    check(MFSetAttributeRatio(type.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1));
    check(type->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive));
    check(type->SetBlob(MF_MT_MPEG_SEQUENCE_HEADER, header.data(), DWORD(header.size())));

    ComPtr<IMFAttributes> attributes;
    check(MFCreateAttributes(&attributes, 1));
    check(attributes->SetGUID(MF_TRANSCODE_CONTAINERTYPE, MFTranscodeContainerType_MPEG4));
    // Keep the default backpressure if the destination is slow.
    const auto bytes = file(path, &out->target);
    check(MFCreateSinkWriterFromURL(nullptr, bytes.Get(), attributes.Get(), &out->writer));
    check(out->writer->AddStream(type.Get(), &out->stream));
    check(out->writer->SetInputMediaType(out->stream, type.Get(), nullptr));
    check(out->writer->BeginWriting());
    return out.release();
} catch (...) {
    return nullptr;
}

int hhh_mp4_add(hhh_mp4 *out, const uint8_t *data, size_t len, int64_t pts,
                int64_t duration, int key) try {
    if (!len || len > UINT32_MAX || duration <= 0 || pts <= out->last ||
        pts > INT64_MAX / 10 - duration || (out->last < 0 && !key)) return E_INVALIDARG;
    ComPtr<IMFMediaBuffer> buffer;
    check(MFCreateMemoryBuffer(DWORD(len), &buffer));
    BYTE *dst = nullptr;
    check(buffer->Lock(&dst, nullptr, nullptr));
    const bool valid = annex_b(dst, data, len);
    check(buffer->Unlock());
    if (!valid) return E_INVALIDARG;
    check(buffer->SetCurrentLength(DWORD(len)));
    ComPtr<IMFSample> sample;
    check(MFCreateSample(&sample));
    check(sample->AddBuffer(buffer.Get()));
    check(sample->SetSampleTime(pts * 10));
    check(sample->SetSampleDuration(duration * 10));
    check(sample->SetUINT32(MFSampleExtension_CleanPoint, key != 0));
    check(out->writer->WriteSample(out->stream, sample.Get()));
    out->last = pts;
    return 0;
} catch (HRESULT hr) {
    return hr;
} catch (...) {
    return E_FAIL;
}

int hhh_mp4_finish(hhh_mp4 *out) try {
    if (out->last < 0) return E_INVALIDARG;
    check(out->writer->Finalize());
    out->writer.Reset();
    STATSTG info{};
    check(out->target->Stat(&info, STATFLAG_NONAME));
    scrub(out->target.Get(), 0, info.cbSize.QuadPart, 0);
    return out->target->Commit(STGC_DEFAULT);
} catch (...) {
    return E_FAIL;
}

void hhh_mp4_free(hhh_mp4 *out) {
    delete out;
}

int hhh_mp4_inspect(const char *path, int64_t *frames, int64_t *duration,
                    uint32_t *width, uint32_t *height) try {
    Media media;
    media.start();
    const auto bytes = file(path, nullptr);
    ComPtr<IMFSourceReader> reader;
    check(MFCreateSourceReaderFromByteStream(bytes.Get(), nullptr, &reader));
    constexpr DWORD video = DWORD(MF_SOURCE_READER_FIRST_VIDEO_STREAM);
    ComPtr<IMFMediaType> type;
    check(reader->GetCurrentMediaType(video, &type));
    GUID subtype;
    check(type->GetGUID(MF_MT_SUBTYPE, &subtype));
    if (subtype != MFVideoFormat_H264) return E_INVALIDARG;
    check(MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, width, height));
    int64_t count = 0, end = 0;
    for (;;) {
        DWORD flags = 0;
        LONGLONG pts = 0;
        ComPtr<IMFSample> sample;
        check(reader->ReadSample(video, 0, nullptr, &flags, &pts, &sample));
        if (flags & MF_SOURCE_READERF_ERROR) return E_FAIL;
        if (sample) {
            LONGLONG time = 0;
            check(sample->GetSampleDuration(&time));
            if (time <= 0 || pts < 0 || pts > INT64_MAX - time) return E_FAIL;
            end = pts + time;
            ++count;
        }
        if (flags & MF_SOURCE_READERF_ENDOFSTREAM) break;
    }
    *frames = count;
    *duration = end / 10 + (end % 10 >= 5);
    return count ? 0 : E_FAIL;
} catch (HRESULT hr) {
    return hr;
} catch (...) {
    return E_FAIL;
}
