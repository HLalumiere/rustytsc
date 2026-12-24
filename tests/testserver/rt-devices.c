/**
 * rt-server's module for drives (rdpdr) and location (rt-server.h). Licensed as rt-server.c
 * (Apache-2.0).
 *
 * Drives: once the client joined the rdpdr channel (post-connect), FreeRDP's rdpdr server
 * runs it on a thread of its own: the announce, the client's capabilities (each logged),
 * the user logged on, then the client's device list, each device logged as it comes:
 *   connection N: rdpdr: the client joined the channel | didn't join the channel
 *   connection N: rdpdr capability general|printer|port|drive|smartcard version V
 *   connection N: device drive|printer|serial|parallel|smartcard|other NAME (id I)
 *   connection N: device removed (id I)
 * A drive's NAME is the one it announced (FreeRDP's client: "home", "_tmp", a removable
 * medium's folder name); other devices' their DOS name. Commands, one at a time, each
 * answered by one last line:
 *   drive write NAME PATH TEXT  a new file (or one written over) on that drive, TEXT in
 *                               it: "connection N: drive write NAME PATH: B bytes written"
 *   drive read NAME PATH        a file's first 4096 bytes: "connection N: drive read NAME
 *                               PATH: B bytes "TEXT"" (\xNN for what isn't printable)
 *   drive list NAME [PATH]      a folder (the drive's own by default), one line a name
 *                               ("connection N: drive entry NAME PATH: FILE"), then
 *                               "connection N: drive list NAME PATH: E entries"
 * PATH as on the remote, \ or / between names (/ alone is the drive's own folder).
 * Failed: "connection N: drive OP NAME PATH: failed (open|write|read|close|list 0xSTATUS)",
 * or ": no such drive", or "connection N: drive busy" while another is under way.
 *
 * Location, with --location (for every connection; without it no location channel opens,
 * so other sessions don't get one): once drdynvc is ready (poll), FreeRDP's location
 * server opens the channel on a thread of its own and says it is ready (Server Ready,
 * version 2.0); each PDU the client sends is logged:
 *   connection N: location: client ready (version 0xV, flags 0xF)
 *   connection N: location: position LAT LON altitude A m
 *   connection N: location: 2D delta LAT LON | 3D delta LAT LON altitude A m
 * "location" (the command) says the last position: "connection N: location: last
 * position LAT LON altitude A m", or "connection N: location: no position yet".
 * --location-no-ready (implies --location): the channel opens, but the server never says
 * it is ready, so a client sends nothing (the smoke test's control).
 */
#include <stdio.h>
#include <string.h>

#include <winpr/crt.h>
#include <winpr/nt.h>
#include <winpr/file.h>
#include <winpr/synch.h>
#include <winpr/wtsapi.h>

#include <freerdp/channels/wtsvc.h>
#include <freerdp/channels/drdynvc.h>
#include <freerdp/channels/rdpdr.h>
#include <freerdp/channels/location.h>
#include <freerdp/server/rdpdr.h>
#include <freerdp/server/location.h>

#include "rt-server.h"

#define MAX_DEVICES 64
#define READ_MAX 4096
/* What a log line shows of a file read or of a name. */
#define SHOW_MAX 200

static BOOL location_on = FALSE;
static BOOL location_no_ready = FALSE;

typedef enum
{
	OP_NONE,
	OP_WRITE,
	OP_READ,
	OP_LIST
} rtOpKind;

typedef struct
{
	unsigned id; /* the connection's, for the channels' threads */
	RdpdrServerContext* rdpdr;
	BOOL rdpdr_started;
	CRITICAL_SECTION lock; /* the devices, `busy`, and the last position */
	BOOL lock_made;
	struct
	{
		UINT32 id, type;
		char name[SHOW_MAX + 8];
	} dev[MAX_DEVICES];
	size_t ndev;
	/* The drive operation under way: set by the command (the connection's thread), then
	 * carried on and ended by the rdpdr thread's completions. */
	BOOL busy;
	struct
	{
		rtOpKind kind;
		UINT32 device;
		UINT32 file;
		char name[64];
		char path[256];
		char text[RT_COMMAND_MAX];
		UINT32 done; /* bytes written or read, entries listed */
		char failed[64];
		char data[READ_MAX];
	} op;
	LocationServerContext* loc;
	BOOL loc_opened;
	BOOL have_position;
	double lat, lon;
	INT32 alt;
} rtDevices;

static rtDevices* devices_of(rtPeerContext* c)
{
	return (rtDevices*)c->m[RT_DEVICES];
}

/* Printable ASCII as it is, the rest (and " and \) as \xNN, at most SHOW_MAX characters. */
static void shown(char* out, size_t size, const char* in, size_t len)
{
	size_t o = 0;
	for (size_t i = 0; i < len && o + 5 < size && o < SHOW_MAX; i++)
	{
		const unsigned char ch = (unsigned char)in[i];
		if (ch >= 0x20 && ch < 0x7f && ch != '"' && ch != '\\')
			out[o++] = (char)ch;
		else
			o += (size_t)snprintf(out + o, size - o, "\\x%02x", ch);
	}
	out[o] = '\0';
}

static const char* type_name(UINT32 type)
{
	switch (type)
	{
		case RDPDR_DTYP_FILESYSTEM:
			return "drive";
		case RDPDR_DTYP_PRINT:
			return "printer";
		case RDPDR_DTYP_SERIAL:
			return "serial";
		case RDPDR_DTYP_PARALLEL:
			return "parallel";
		case RDPDR_DTYP_SMARTCARD:
			return "smartcard";
		default:
			return "other";
	}
}

static const char* cap_name(UINT16 type)
{
	switch (type)
	{
		case CAP_GENERAL_TYPE:
			return "general";
		case CAP_PRINTER_TYPE:
			return "printer";
		case CAP_PORT_TYPE:
			return "port";
		case CAP_DRIVE_TYPE:
			return "drive";
		case CAP_SMARTCARD_TYPE:
			return "smartcard";
		default:
			return "unknown";
	}
}

/* --- Drives: what the client announces (the rdpdr thread) ------------------------------- */

static UINT on_caps(RdpdrServerContext* ctx, const RDPDR_CAPABILITY_HEADER* h, size_t size,
                    const BYTE* data)
{
	rtDevices* d = ctx->data;
	WINPR_UNUSED(size);
	WINPR_UNUSED(data);
	rt_say("connection %u: rdpdr capability %s version %" PRIu32, d->id, cap_name(h->CapabilityType),
	       h->Version);
	return CHANNEL_RC_OK;
}

static UINT on_device(RdpdrServerContext* ctx, const RdpdrDevice* dev)
{
	rtDevices* d = ctx->data;
	char raw[64] = { 0 };
	char name[SHOW_MAX + 8] = { 0 };
	/* A drive's DeviceData is its name, UTF-8 and ended by a NUL (FreeRDP's client). */
	if (dev->DeviceType == RDPDR_DTYP_FILESYSTEM && dev->DeviceDataLength > 0 && dev->DeviceData)
		memcpy(raw, dev->DeviceData, MIN(dev->DeviceDataLength, sizeof(raw) - 1));
	if (!raw[0])
		memcpy(raw, dev->PreferredDosName, sizeof(dev->PreferredDosName));
	shown(name, sizeof(name), raw, strnlen(raw, sizeof(raw) - 1));
	/* FreeRDP's client announces its whole list again for each removable medium it adds:
	 * a device announced again takes its own entry's place (one entry an id). */
	EnterCriticalSection(&d->lock);
	size_t i = 0;
	while (i < d->ndev && d->dev[i].id != dev->DeviceId)
		i++;
	const BOOL kept = i < MAX_DEVICES;
	if (kept)
	{
		d->dev[i].id = dev->DeviceId;
		d->dev[i].type = dev->DeviceType;
		(void)snprintf(d->dev[i].name, sizeof(d->dev[i].name), "%s", name);
		if (i == d->ndev)
			d->ndev++;
	}
	LeaveCriticalSection(&d->lock);
	rt_say("connection %u: device %s %s (id %" PRIu32 ")", d->id, type_name(dev->DeviceType), name,
	       dev->DeviceId);
	if (!kept)
		rt_say("connection %u: device table full (%d): id %" PRIu32 " not kept", d->id, MAX_DEVICES,
		       dev->DeviceId);
	return CHANNEL_RC_OK;
}

static UINT on_device_removed(RdpdrServerContext* ctx, UINT32 id, const RdpdrDevice* dev)
{
	rtDevices* d = ctx->data;
	WINPR_UNUSED(dev);
	/* Every entry with that id: a command must never reach a device the client dropped. */
	EnterCriticalSection(&d->lock);
	for (size_t i = 0; i < d->ndev;)
		if (d->dev[i].id == id)
			d->dev[i] = d->dev[--d->ndev];
		else
			i++;
	LeaveCriticalSection(&d->lock);
	rt_say("connection %u: device removed (id %" PRIu32 ")", d->id, id);
	return CHANNEL_RC_OK;
}

/* --- Drives: one operation at a time ---------------------------------------------------- */

static const char* op_name(rtOpKind k)
{
	return k == OP_WRITE ? "write" : k == OP_READ ? "read" : "list";
}

/* The operation's last line, said once the next one may start: whoever waits for the line
 * sends the next at once. (Made first: the next one takes `op` over.) */
static void op_end(rtDevices* d)
{
	const char* what = op_name(d->op.kind);
	char last[1000] = { 0 };
	if (d->op.failed[0])
		(void)snprintf(last, sizeof(last), "drive %s %s %s: failed (%s)", what, d->op.name,
		               d->op.path, d->op.failed);
	else if (d->op.kind == OP_WRITE)
		(void)snprintf(last, sizeof(last), "drive write %s %s: %" PRIu32 " bytes written",
		               d->op.name, d->op.path, d->op.done);
	else if (d->op.kind == OP_READ)
	{
		char text[SHOW_MAX + 8] = { 0 };
		shown(text, sizeof(text), d->op.data, d->op.done);
		(void)snprintf(last, sizeof(last), "drive read %s %s: %" PRIu32 " bytes \"%s\"", d->op.name,
		               d->op.path, d->op.done, text);
	}
	else
		(void)snprintf(last, sizeof(last), "drive list %s %s: %" PRIu32 " entries", d->op.name,
		               d->op.path, d->op.done);
	EnterCriticalSection(&d->lock);
	d->busy = FALSE;
	LeaveCriticalSection(&d->lock);
	rt_say("connection %u: %s", d->id, last);
}

static void op_failed(rtDevices* d, const char* step, UINT32 status)
{
	if (!d->op.failed[0])
		(void)snprintf(d->op.failed, sizeof(d->op.failed), "%s 0x%08" PRIX32, step, status);
}

/* The file is open: write or read it. */
static void on_open(RdpdrServerContext* ctx, void* data, UINT32 status, UINT32 device, UINT32 file)
{
	rtDevices* d = data;
	WINPR_UNUSED(device);
	if (status != STATUS_SUCCESS)
	{
		op_failed(d, "open", status);
		op_end(d);
		return;
	}
	d->op.file = file;
	UINT rc = 0;
	if (d->op.kind == OP_WRITE)
		rc = ctx->DriveWriteFile(ctx, d, d->op.device, file, d->op.text, (UINT32)strlen(d->op.text), 0);
	else
		rc = ctx->DriveReadFile(ctx, d, d->op.device, file, READ_MAX, 0);
	if (rc != CHANNEL_RC_OK)
	{
		op_failed(d, op_name(d->op.kind), rc);
		op_end(d);
	}
}

/* Closed: the operation's end (written and closed: on the client's disk). */
static void on_close(RdpdrServerContext* ctx, void* data, UINT32 status)
{
	rtDevices* d = data;
	WINPR_UNUSED(ctx);
	if (status != STATUS_SUCCESS)
		op_failed(d, "close", status);
	op_end(d);
}

static void close_file(RdpdrServerContext* ctx, rtDevices* d)
{
	const UINT rc = ctx->DriveCloseFile(ctx, d, d->op.device, d->op.file);
	if (rc != CHANNEL_RC_OK)
	{
		op_failed(d, "close", rc);
		op_end(d);
	}
}

static void on_write(RdpdrServerContext* ctx, void* data, UINT32 status, UINT32 written)
{
	rtDevices* d = data;
	if (status != STATUS_SUCCESS)
		op_failed(d, "write", status);
	d->op.done = written;
	close_file(ctx, d);
}

static void on_read(RdpdrServerContext* ctx, void* data, UINT32 status, const char* buffer,
                    UINT32 length)
{
	rtDevices* d = data;
	if (status != STATUS_SUCCESS)
		op_failed(d, "read", status);
	d->op.done = MIN(length, (UINT32)sizeof(d->op.data));
	if (buffer && d->op.done)
		memcpy(d->op.data, buffer, d->op.done);
	close_file(ctx, d);
}

/* One entry, or the end (no more files, or a failure): FreeRDP's server then closes the
 * folder itself, with no completion of ours. */
static void on_entry(RdpdrServerContext* ctx, void* data, UINT32 status,
                     FILE_DIRECTORY_INFORMATION* fdi)
{
	rtDevices* d = data;
	WINPR_UNUSED(ctx);
	/* A success without an entry isn't the end: FreeRDP's server asks again, and the end
	 * (no more files) comes after it. */
	if (status == STATUS_SUCCESS)
	{
		if (fdi)
		{
			char name[SHOW_MAX + 8] = { 0 };
			shown(name, sizeof(name), fdi->FileName, strnlen(fdi->FileName, sizeof(fdi->FileName)));
			d->op.done++;
			rt_say("connection %u: drive entry %s %s: %s", d->id, d->op.name, d->op.path, name);
		}
		return;
	}
	if (status != STATUS_SUCCESS && status != (UINT32)STATUS_NO_MORE_FILES)
		op_failed(d, "list", status);
	op_end(d);
}

static void on_nothing(RdpdrServerContext* ctx, void* data, UINT32 status)
{
	WINPR_UNUSED(ctx);
	WINPR_UNUSED(data);
	WINPR_UNUSED(status);
}

/* drive write|read|list NAME [PATH [TEXT]] (the connection's thread). */
static BOOL drive_command(rtDevices* d, const char* line)
{
	char op[8] = { 0 }, name[64] = { 0 }, path[256] = { 0 };
	int used = 0;
	const int n = sscanf(line, "drive %7s %63s %255s %n", op, name, path, &used);
	rtOpKind kind = OP_NONE;
	if (n >= 2 && strcmp(op, "write") == 0)
		kind = OP_WRITE;
	else if (n >= 2 && strcmp(op, "read") == 0)
		kind = OP_READ;
	else if (n >= 2 && strcmp(op, "list") == 0)
		kind = OP_LIST;
	if (kind == OP_NONE || (kind != OP_LIST && n < 3) ||
	    (kind == OP_WRITE && (used == 0 || !line[used])) || (kind != OP_WRITE && used && line[used]))
	{
		rt_say("connection %u: drive: usage: drive write NAME PATH TEXT | drive read NAME PATH | "
		       "drive list NAME [PATH]",
		       d->id);
		return TRUE;
	}
	if (n < 3)
		strcpy(path, "/");
	if (!d->rdpdr_started)
	{
		rt_say("connection %u: drive %s %s %s: no drives (rdpdr not joined)", d->id, op, name, path);
		return TRUE;
	}
	EnterCriticalSection(&d->lock);
	const BOOL busy = d->busy;
	UINT32 device = 0;
	BOOL found = FALSE;
	for (size_t i = 0; i < d->ndev && !found; i++)
		if (d->dev[i].type == RDPDR_DTYP_FILESYSTEM && strcmp(d->dev[i].name, name) == 0)
		{
			device = d->dev[i].id;
			found = TRUE;
		}
	if (!busy && found)
		d->busy = TRUE;
	LeaveCriticalSection(&d->lock);
	if (busy)
	{
		rt_say("connection %u: drive busy", d->id);
		return TRUE;
	}
	if (!found)
	{
		rt_say("connection %u: drive %s %s %s: no such drive", d->id, op, name, path);
		return TRUE;
	}
	memset(&d->op, 0, sizeof(d->op));
	d->op.kind = kind;
	d->op.device = device;
	(void)snprintf(d->op.name, sizeof(d->op.name), "%s", name);
	(void)snprintf(d->op.path, sizeof(d->op.path), "%s", path);
	if (kind == OP_WRITE)
		(void)snprintf(d->op.text, sizeof(d->op.text), "%s", line + used);
	/* As the remote names it, from the drive's own folder ("": FreeRDP's server turns / into
	 * \ itself). */
	const char* remote = strcmp(path, "/") == 0 || strcmp(path, "\\") == 0 ? "" : path;
	RdpdrServerContext* ctx = d->rdpdr;
	UINT rc = 0;
	if (kind == OP_WRITE)
		rc = ctx->DriveOpenFile(ctx, d, device, remote, GENERIC_WRITE, FILE_OVERWRITE_IF);
	else if (kind == OP_READ)
		rc = ctx->DriveOpenFile(ctx, d, device, remote, GENERIC_READ, FILE_OPEN);
	else
		rc = ctx->DriveQueryDirectory(ctx, d, device, remote);
	if (rc != CHANNEL_RC_OK)
	{
		op_failed(d, kind == OP_LIST ? "list" : "open", rc);
		op_end(d);
	}
	return TRUE;
}

/* --- Location (the location server's thread) ------------------------------------------- */

/* The channel is made (its creation request sent): Server Ready goes right after it,
 * unless withheld. */
static BOOL on_channel_id(LocationServerContext* ctx, UINT32 channel)
{
	rtDevices* d = ctx->userdata;
	if (location_no_ready)
	{
		rt_say("connection %u: location: channel %" PRIu32
		       " made, Server Ready withheld (--location-no-ready)",
		       d->id, channel);
		return TRUE;
	}
	const RDPLOCATION_SERVER_READY_PDU ready = { .protocolVersion = RDPLOCATION_PROTOCOL_VERSION_200,
		                                         .flags = 0 };
	const UINT rc = ctx->ServerReady(ctx, &ready);
	if (rc == CHANNEL_RC_OK)
		rt_say("connection %u: location: channel %" PRIu32 " made, Server Ready sent", d->id, channel);
	else
		rt_say("connection %u: location: sending Server Ready failed (%" PRIu32 ")", d->id, rc);
	return TRUE;
}

static UINT on_client_ready(LocationServerContext* ctx, const RDPLOCATION_CLIENT_READY_PDU* pdu)
{
	rtDevices* d = ctx->userdata;
	rt_say("connection %u: location: client ready (version 0x%08" PRIX32 ", flags 0x%" PRIX32 ")",
	       d->id, (UINT32)pdu->protocolVersion, pdu->flags);
	return CHANNEL_RC_OK;
}

static UINT on_position(LocationServerContext* ctx, const RDPLOCATION_BASE_LOCATION3D_PDU* pdu)
{
	rtDevices* d = ctx->userdata;
	EnterCriticalSection(&d->lock);
	d->lat = pdu->latitude;
	d->lon = pdu->longitude;
	d->alt = pdu->altitude;
	d->have_position = TRUE;
	LeaveCriticalSection(&d->lock);
	rt_say("connection %u: location: position %.6f %.6f altitude %" PRId32 " m", d->id,
	       pdu->latitude, pdu->longitude, pdu->altitude);
	return CHANNEL_RC_OK;
}

static UINT on_delta2d(LocationServerContext* ctx, const RDPLOCATION_LOCATION2D_DELTA_PDU* pdu)
{
	rtDevices* d = ctx->userdata;
	rt_say("connection %u: location: 2D delta %.6f %.6f", d->id, pdu->latitudeDelta,
	       pdu->longitudeDelta);
	return CHANNEL_RC_OK;
}

static UINT on_delta3d(LocationServerContext* ctx, const RDPLOCATION_LOCATION3D_DELTA_PDU* pdu)
{
	rtDevices* d = ctx->userdata;
	rt_say("connection %u: location: 3D delta %.6f %.6f altitude %" PRId32 " m", d->id,
	       pdu->latitudeDelta, pdu->longitudeDelta, pdu->altitudeDelta);
	return CHANNEL_RC_OK;
}

/* --- The module's hooks ------------------------------------------------------------------ */

static BOOL dev_option(const char* arg)
{
	if (strcmp(arg, "--location") == 0)
	{
		location_on = TRUE;
		return TRUE;
	}
	if (strcmp(arg, "--location-no-ready") == 0)
	{
		location_on = location_no_ready = TRUE;
		return TRUE;
	}
	return FALSE;
}

static BOOL dev_init(rtPeerContext* c)
{
	rtDevices* d = calloc(1, sizeof(*d));
	if (!d)
		return FALSE;
	c->m[RT_DEVICES] = d;
	InitializeCriticalSection(&d->lock);
	d->lock_made = TRUE;
	return TRUE;
}

/* rdpdr is a static channel: whether the client joined it is known now. */
static BOOL dev_post_connect(rtPeerContext* c)
{
	rtDevices* d = devices_of(c);
	d->id = c->id;
	if (d->rdpdr)
		return TRUE;
	if (!WTSVirtualChannelManagerIsChannelJoined(c->vcm, RDPDR_SVC_CHANNEL_NAME))
	{
		rt_say("connection %u: rdpdr: the client didn't join the channel", c->id);
		return TRUE;
	}
	RdpdrServerContext* r = d->rdpdr = rdpdr_server_context_new(c->vcm);
	if (!r)
		return FALSE;
	r->data = d;
	r->rdpcontext = &c->_p;
	/* Drives and printers: no smart cards, serial or parallel ports asked for. */
	r->supported = RDPDR_DTYP_FILESYSTEM | RDPDR_DTYP_PRINT;
	r->ReceiveCaps = on_caps;
	r->ReceiveDeviceAnnounce = on_device;
	r->ReceiveDeviceRemove = on_device_removed;
	/* Called unchecked by FreeRDP's server: all of them set. */
	r->OnDriveOpenFileComplete = on_open;
	r->OnDriveReadFileComplete = on_read;
	r->OnDriveWriteFileComplete = on_write;
	r->OnDriveCloseFileComplete = on_close;
	r->OnDriveQueryDirectoryComplete = on_entry;
	r->OnDriveCreateDirectoryComplete = on_nothing;
	r->OnDriveDeleteDirectoryComplete = on_nothing;
	r->OnDriveDeleteFileComplete = on_nothing;
	r->OnDriveRenameFileComplete = on_nothing;
	const UINT rc = r->Start(r);
	if (rc != CHANNEL_RC_OK)
	{
		rt_say("connection %u: rdpdr: starting failed (%" PRIu32 "), no drives", c->id, rc);
		return TRUE;
	}
	d->rdpdr_started = TRUE;
	rt_say("connection %u: rdpdr: the client joined the channel", c->id);
	return TRUE;
}

/* With --location, the location channel opens once drdynvc is ready, on the location
 * server's own thread (opening waits up to a second for the channel manager: not on this
 * one). */
static BOOL dev_poll(rtPeerContext* c)
{
	rtDevices* d = devices_of(c);
	if (!location_on || !d || d->loc_opened)
		return TRUE;
	if (!WTSVirtualChannelManagerIsChannelJoined(c->vcm, DRDYNVC_SVC_CHANNEL_NAME) ||
	    WTSVirtualChannelManagerGetDrdynvcState(c->vcm) != DRDYNVC_STATE_READY)
		return TRUE;
	d->loc_opened = TRUE;
	d->id = c->id;
	LocationServerContext* l = d->loc = location_server_context_new(c->vcm);
	if (!l)
		return FALSE;
	l->userdata = d;
	l->ChannelIdAssigned = on_channel_id;
	l->ClientReady = on_client_ready;
	l->BaseLocation3D = on_position;
	l->Location2DDelta = on_delta2d;
	l->Location3DDelta = on_delta3d;
	UINT rc = l->Initialize(l, FALSE);
	if (rc == CHANNEL_RC_OK)
		rc = l->Open(l);
	if (rc != CHANNEL_RC_OK)
		rt_say("connection %u: location: opening failed (%" PRIu32 ")", c->id, rc);
	return TRUE;
}

static BOOL dev_command(rtPeerContext* c, const char* line)
{
	rtDevices* d = devices_of(c);
	if (strncmp(line, "drive", 5) == 0)
		return drive_command(d, line);
	if (strcmp(line, "location") != 0)
	{
		rt_say("connection %u: location: usage: location", c->id);
		return TRUE;
	}
	EnterCriticalSection(&d->lock);
	const BOOL have = d->have_position;
	const double lat = d->lat, lon = d->lon;
	const INT32 alt = d->alt;
	LeaveCriticalSection(&d->lock);
	if (have)
		rt_say("connection %u: location: last position %.6f %.6f altitude %" PRId32 " m", c->id, lat,
		       lon, alt);
	else
		rt_say("connection %u: location: no position yet", c->id);
	return TRUE;
}

static void dev_free(rtPeerContext* c)
{
	rtDevices* d = devices_of(c);
	if (!d)
		return;
	if (d->loc)
	{
		(void)d->loc->Close(d->loc);
		location_server_context_free(d->loc);
	}
	if (d->rdpdr)
	{
		/* Safe after a failed start too: it closes what was opened. */
		(void)d->rdpdr->Stop(d->rdpdr);
		rdpdr_server_context_free(d->rdpdr);
	}
	if (d->lock_made)
		DeleteCriticalSection(&d->lock);
	free(d);
	c->m[RT_DEVICES] = NULL;
}

const rtModule rt_devices_module = {
	.name = "devices",
	.words = "drive location",
	.option = dev_option,
	.init = dev_init,
	.post_connect = dev_post_connect,
	.poll = dev_poll,
	.command = dev_command,
	.free = dev_free,
};
