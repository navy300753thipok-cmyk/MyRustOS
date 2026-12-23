/* Media Foundation of Windows as encoder and as second decoder, to compare with ours (clang mf.c -o mf.exe)
   aac OUT.m4a RATE CHANNELS KBPS SECONDS | h264 OUT.mp4 W H FPS FRAMES KBPS PROFILE BFRAMES | pcm IN OUT.pcm | yuv IN OUT.yuv */
#define COBJMACROS
#include <windows.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <mferror.h>
#include <codecapi.h>
#include <initguid.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#pragma comment(lib, "mfplat.lib")
#pragma comment(lib, "mfreadwrite.lib")
#pragma comment(lib, "mfuuid.lib")
#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "strmiids.lib")
#define T(x) do { HRESULT r_ = (x); if (FAILED(r_)) { printf("line %d: %s = %08lx\n", __LINE__, #x, r_); exit(1); } } while (0)

static wchar_t *wide(const char *s) { static wchar_t w[4][300]; static int i; i = (i + 1) % 4; MultiByteToWideChar(CP_UTF8, 0, s, -1, w[i], 300); return w[i]; }
static void put(IMFSinkWriter *w, DWORD stream, const void *data, DWORD size, LONGLONG time, LONGLONG length)
{
	IMFMediaBuffer *b; IMFSample *s; BYTE *p;
	T(MFCreateMemoryBuffer(size, &b)); T(IMFMediaBuffer_Lock(b, &p, NULL, NULL)); memcpy(p, data, size); IMFMediaBuffer_Unlock(b); IMFMediaBuffer_SetCurrentLength(b, size);
	T(MFCreateSample(&s)); IMFSample_AddBuffer(s, b); IMFSample_SetSampleTime(s, time); IMFSample_SetSampleDuration(s, length);
	T(IMFSinkWriter_WriteSample(w, stream, s)); IMFSample_Release(s); IMFMediaBuffer_Release(b);
}

static unsigned seed = 7;
static double noise(void) { seed = seed * 1103515245 + 12345; return ((seed >> 16) & 0x7fff) / 16384.0 - 1; }

static void aac(char **a)
{
	int rate = atoi(a[1]), ch = atoi(a[2]), kbps = atoi(a[3]), n = (int)(rate * atof(a[4]));
	IMFSinkWriter *w; IMFMediaType *o, *i; DWORD st;
	T(MFCreateSinkWriterFromURL(wide(a[0]), NULL, NULL, &w));
	T(MFCreateMediaType(&o)); IMFMediaType_SetGUID(o, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio); IMFMediaType_SetGUID(o, &MF_MT_SUBTYPE, &MFAudioFormat_AAC);
	IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16); IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_SAMPLES_PER_SECOND, rate);
	IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_NUM_CHANNELS, ch); IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 125);
	T(IMFSinkWriter_AddStream(w, o, &st));
	T(MFCreateMediaType(&i)); IMFMediaType_SetGUID(i, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio); IMFMediaType_SetGUID(i, &MF_MT_SUBTYPE, &MFAudioFormat_PCM);
	IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_SAMPLES_PER_SECOND, rate); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_NUM_CHANNELS, ch);
	IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_BLOCK_ALIGNMENT, ch * 2); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * ch * 2);
	T(IMFSinkWriter_SetInputMediaType(w, st, i, NULL)); T(IMFSinkWriter_BeginWriting(w));
	short *pcm = malloc(n * ch * 2);
	for (int k = 0; k < n; k++) { /* chords that glide, drum hits every 0.4 s, noise that comes and goes: every tool of the encoder */
		double t = (double)k / rate, hit = fmod(t, 0.4), v[8];
		for (int c = 0; c < ch; c++) {
			double f = 220 * (c + 1) * (1 + 0.2 * sin(t));
			v[c] = 0.2 * sin(6.2831853 * f * t) + 0.12 * sin(6.2831853 * 1760 * t + c) + 0.05 * sin(6.2831853 * 6000 * t);
			v[c] += 0.45 * exp(-hit * 60) * noise() + (fmod(t, 3) > 2 ? 0.1 * noise() : 0);
			if (fmod(t, 5) > 4) v[c] = v[0];
			pcm[k * ch + c] = (short)(v[c] * 32000 > 32767 ? 32767 : v[c] * 32000 < -32768 ? -32768 : v[c] * 32000);
		}
	}
	for (int k = 0; k < n; k += 1024) { int m = n - k < 1024 ? n - k : 1024; put(w, st, pcm + k * ch, m * ch * 2, k * 10000000LL / rate, m * 10000000LL / rate); }
	T(IMFSinkWriter_Finalize(w));
}

static void h264(char **a)
{
	int W = atoi(a[1]), H = atoi(a[2]), fps = atoi(a[3]), frames = atoi(a[4]), kbps = atoi(a[5]), profile = atoi(a[6]), bf = atoi(a[7]);
	IMFSinkWriter *w; IMFMediaType *o, *i; DWORD st; IMFAttributes *at;
	T(MFCreateSinkWriterFromURL(wide(a[0]), NULL, NULL, &w));
	T(MFCreateMediaType(&o)); IMFMediaType_SetGUID(o, &MF_MT_MAJOR_TYPE, &MFMediaType_Video); IMFMediaType_SetGUID(o, &MF_MT_SUBTYPE, &MFVideoFormat_H264);
	IMFMediaType_SetUINT32(o, &MF_MT_AVG_BITRATE, kbps * 1000); IMFMediaType_SetUINT32(o, &MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive); IMFMediaType_SetUINT32(o, &MF_MT_MPEG2_PROFILE, profile);
	IMFMediaType_SetUINT64(o, &MF_MT_FRAME_SIZE, (UINT64)W << 32 | H); IMFMediaType_SetUINT64(o, &MF_MT_FRAME_RATE, (UINT64)fps << 32 | 1); IMFMediaType_SetUINT64(o, &MF_MT_PIXEL_ASPECT_RATIO, 1ULL << 32 | 1);
	T(IMFSinkWriter_AddStream(w, o, &st));
	T(MFCreateMediaType(&i)); IMFMediaType_SetGUID(i, &MF_MT_MAJOR_TYPE, &MFMediaType_Video); IMFMediaType_SetGUID(i, &MF_MT_SUBTYPE, &MFVideoFormat_NV12);
	IMFMediaType_SetUINT32(i, &MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive); IMFMediaType_SetUINT64(i, &MF_MT_FRAME_SIZE, (UINT64)W << 32 | H); IMFMediaType_SetUINT64(i, &MF_MT_FRAME_RATE, (UINT64)fps << 32 | 1); IMFMediaType_SetUINT64(i, &MF_MT_PIXEL_ASPECT_RATIO, 1ULL << 32 | 1);
	T(MFCreateAttributes(&at, 4)); IMFAttributes_SetUINT32(at, &CODECAPI_AVEncMPVDefaultBPictureCount, bf); IMFAttributes_SetUINT32(at, &CODECAPI_AVEncH264CABACEnable, profile != 66); IMFAttributes_SetUINT32(at, &CODECAPI_AVEncMPVGOPSize, 40);
	T(IMFSinkWriter_SetInputMediaType(w, st, i, at)); T(IMFSinkWriter_BeginWriting(w));
	BYTE *f = malloc(W * H * 3 / 2);
	for (int k = 0; k < frames; k++) { /* sliding stripes, a ball, noise in a corner, a cut now and then */
		int scene = k / 55;
		for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
			int v = scene % 2 ? ((x * 3 + k * 5) ^ (y * 2)) & 255 : 60 + (int)(50 * sin((x + k * 2.3) / 17.0) + 50 * cos((y - k * 1.7) / 23.0));
			int dx = x - (W / 2 + (int)(W / 3 * sin(k / 9.0))), dy = y - (H / 2 + (int)(H / 3 * cos(k / 7.0)));
			if (dx * dx + dy * dy < H * H / 40) v = 235 - (dx * dx + dy * dy) * 60 / (H * H / 40);
			if (x < W / 5 && y < H / 5) v = 128 + (int)(noise() * 90);
			f[y * W + x] = v < 0 ? 0 : v > 255 ? 255 : v;
		}
		for (int y = 0; y < H / 2; y++) for (int x = 0; x < W / 2; x++) { BYTE *c = f + W * H + y * W + x * 2; c[0] = 128 + (int)(60 * sin((x + k) / 21.0)); c[1] = 128 + (int)(60 * cos((y + k * 2) / 31.0 + scene)); }
		put(w, st, f, W * H * 3 / 2, k * 10000000LL / fps, 10000000LL / fps);
	}
	T(IMFSinkWriter_Finalize(w));
}

/* OUT.mp4 W H FPS SECONDS: sound and picture together. A counter runs, every full second flashes and beeps */
static void av(char **a)
{
	int W = atoi(a[1]), H = atoi(a[2]), fps = atoi(a[3]), secs = atoi(a[4]);
	IMFSinkWriter *w; IMFMediaType *o, *i; DWORD vs, as;
	T(MFCreateSinkWriterFromURL(wide(a[0]), NULL, NULL, &w));
	T(MFCreateMediaType(&o)); IMFMediaType_SetGUID(o, &MF_MT_MAJOR_TYPE, &MFMediaType_Video); IMFMediaType_SetGUID(o, &MF_MT_SUBTYPE, &MFVideoFormat_H264);
	IMFMediaType_SetUINT32(o, &MF_MT_AVG_BITRATE, W * H * 3); IMFMediaType_SetUINT32(o, &MF_MT_INTERLACE_MODE, 2); IMFMediaType_SetUINT32(o, &MF_MT_MPEG2_PROFILE, 100);
	IMFMediaType_SetUINT64(o, &MF_MT_FRAME_SIZE, (UINT64)W << 32 | H); IMFMediaType_SetUINT64(o, &MF_MT_FRAME_RATE, (UINT64)fps << 32 | 1);
	T(IMFSinkWriter_AddStream(w, o, &vs));
	T(MFCreateMediaType(&i)); IMFMediaType_SetGUID(i, &MF_MT_MAJOR_TYPE, &MFMediaType_Video); IMFMediaType_SetGUID(i, &MF_MT_SUBTYPE, &MFVideoFormat_NV12);
	IMFMediaType_SetUINT32(i, &MF_MT_INTERLACE_MODE, 2); IMFMediaType_SetUINT64(i, &MF_MT_FRAME_SIZE, (UINT64)W << 32 | H); IMFMediaType_SetUINT64(i, &MF_MT_FRAME_RATE, (UINT64)fps << 32 | 1);
	T(IMFSinkWriter_SetInputMediaType(w, vs, i, NULL));
	T(MFCreateMediaType(&o)); IMFMediaType_SetGUID(o, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio); IMFMediaType_SetGUID(o, &MF_MT_SUBTYPE, &MFAudioFormat_AAC);
	IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16); IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 44100); IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_NUM_CHANNELS, 2); IMFMediaType_SetUINT32(o, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16000);
	T(IMFSinkWriter_AddStream(w, o, &as));
	T(MFCreateMediaType(&i)); IMFMediaType_SetGUID(i, &MF_MT_MAJOR_TYPE, &MFMediaType_Audio); IMFMediaType_SetGUID(i, &MF_MT_SUBTYPE, &MFAudioFormat_PCM);
	IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_SAMPLES_PER_SECOND, 44100); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_NUM_CHANNELS, 2); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_BLOCK_ALIGNMENT, 4); IMFMediaType_SetUINT32(i, &MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 176400);
	T(IMFSinkWriter_SetInputMediaType(w, as, i, NULL)); T(IMFSinkWriter_BeginWriting(w));
	static const char *font[10] = { "757557557557", "262622622627", "717117747747", "717117717717", "557557711711", "747747717717", "747747757757", "711711711711", "757757757757", "757757717717" };
	BYTE *f = malloc(W * H * 3 / 2); short pcm[2048]; long sound = 0;
	for (int k = 0; k < secs * fps; k++) {
		int flash = k % fps < 3;
		for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) f[y * W + x] = flash ? 235 : 40 + ((x + k * 3) / 32 + y / 32) % 2 * 60;
		int n = k, sx = W / 2 + 60;
		for (int d = 0; d < 5; d++, n /= 10, sx -= 40) for (int y = 0; y < 72; y++) for (int x = 0; x < 28; x++) if (font[n % 10][y / 6] - '0' >> (2 - x / 10) & 1) f[(H / 2 - 36 + y) * W + sx + x] = flash ? 16 : 235;
		for (int y = 0; y < H / 2; y++) for (int x = 0; x < W / 2; x++) { f[W * H + y * W + x * 2] = 100 + x * 56 / (W / 2); f[W * H + y * W + x * 2 + 1] = 100 + y * 56 / (H / 2); }
		put(w, vs, f, W * H * 3 / 2, k * 10000000LL / fps, 10000000LL / fps);
		while (sound * fps < (k + 1) * 44100L) { for (int j = 0; j < 1024; j++) { long at = sound + j; short v = at % 44100 < 4410 ? (short)(9000 * sin(at * 0.1254)) : (short)(700 * sin(at * 0.03)); pcm[j * 2] = pcm[j * 2 + 1] = v; } put(w, as, pcm, 4096, sound * 10000000LL / 44100, 1024 * 10000000LL / 44100); sound += 1024; }
	}
	T(IMFSinkWriter_Finalize(w));
}

static void decode(const char *in, const char *out, int video)
{
	IMFSourceReader *r; IMFMediaType *t; FILE *f = fopen(out, "wb"); DWORD st = video ? MF_SOURCE_READER_FIRST_VIDEO_STREAM : MF_SOURCE_READER_FIRST_AUDIO_STREAM; long total = 0;
	UINT64 size = 0; LONG stride = 0; MFVideoArea area = { 0 }; UINT32 W = 0, H = 0;
	T(MFCreateSourceReaderFromURL(wide(in), NULL, &r)); T(IMFSourceReader_SetStreamSelection(r, MF_SOURCE_READER_ALL_STREAMS, FALSE)); T(IMFSourceReader_SetStreamSelection(r, st, TRUE));
	T(MFCreateMediaType(&t)); IMFMediaType_SetGUID(t, &MF_MT_MAJOR_TYPE, video ? &MFMediaType_Video : &MFMediaType_Audio); IMFMediaType_SetGUID(t, &MF_MT_SUBTYPE, video ? &MFVideoFormat_NV12 : &MFAudioFormat_PCM);
	if (!video) IMFMediaType_SetUINT32(t, &MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
	T(IMFSourceReader_SetCurrentMediaType(r, st, NULL, t));
	for (;;) {
		DWORD flags; LONGLONG when; IMFSample *s; IMFMediaBuffer *b; BYTE *p; DWORD n;
		T(IMFSourceReader_ReadSample(r, st, 0, NULL, &flags, &when, &s));
		if (flags & MF_SOURCE_READERF_ENDOFSTREAM) break;
		if (!s) continue;
		if (video && (W == 0 || flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED)) {
			IMFMediaType *c; T(IMFSourceReader_GetCurrentMediaType(r, st, &c)); IMFMediaType_GetUINT64(c, &MF_MT_FRAME_SIZE, &size); W = size >> 32; H = (UINT32)size; stride = W;
			if (FAILED(IMFMediaType_GetBlob(c, &MF_MT_MINIMUM_DISPLAY_APERTURE, (UINT8 *)&area, sizeof area, NULL))) { area.Area.cx = W; area.Area.cy = H; }
		}
		T(IMFSample_ConvertToContiguousBuffer(s, &b)); T(IMFMediaBuffer_Lock(b, &p, NULL, &n));
		if (!video) fwrite(p, 1, n, f);
		else { for (int y = 0; y < area.Area.cy; y++) fwrite(p + y * stride, 1, area.Area.cx, f);
			for (int c = 0; c < 2; c++) for (int y = 0; y < area.Area.cy / 2; y++) for (int x = 0; x < area.Area.cx / 2; x++) fputc(p[stride * H + y * stride + x * 2 + c], f); }
		total++;
		IMFMediaBuffer_Unlock(b); IMFMediaBuffer_Release(b); IMFSample_Release(s);
	}
	fclose(f);
	printf("%s: %ld samples %lux%lu\n", in, total, area.Area.cx, area.Area.cy);
}

int main(int n, char **a)
{
	T(CoInitializeEx(NULL, COINIT_MULTITHREADED)); T(MFStartup(MF_VERSION, 0));
	if (!strcmp(a[1], "aac")) aac(a + 2); else if (!strcmp(a[1], "h264")) h264(a + 2); else if (!strcmp(a[1], "av")) av(a + 2); else decode(a[2], a[3], !strcmp(a[1], "yuv"));
	return 0;
}
