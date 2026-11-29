/* Headers exposed to Rust. Keep the list in sync with what crates/freerdp wraps. */
#include <winpr/winpr.h>
#include <winpr/wtypes.h>
#include <winpr/synch.h>
#include <winpr/wlog.h>
#include <winpr/ssl.h>

#include <freerdp/version.h>
#include <freerdp/freerdp.h>
#include <freerdp/settings.h>
#include <freerdp/client.h>
#include <freerdp/addin.h>
#include <freerdp/channels/channels.h>
#include <freerdp/event.h>
#include <freerdp/locale/keyboard.h>
#include <freerdp/scancode.h>
#include <freerdp/input.h>
#include <freerdp/update.h>
#include <freerdp/pointer.h>
#include <freerdp/graphics.h>
#include <freerdp/codec/color.h>
#include <freerdp/codec/region.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/gdi/gfx.h>
#include <freerdp/gdi/video.h>

#include <freerdp/client/channels.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/client/file.h>
#include <freerdp/client/cliprdr.h>
#include <freerdp/client/disp.h>
#include <freerdp/client/rdpgfx.h>
#include <freerdp/client/rail.h>
#include <freerdp/client/rdpei.h>
#include <freerdp/client/encomsp.h>
#include <freerdp/client/geometry.h>
#include <freerdp/client/video.h>
#include <freerdp/client/client_cliprdr_file.h>

#include <freerdp/channels/cliprdr.h>
#include <freerdp/channels/disp.h>
#include <freerdp/channels/rdpgfx.h>
#include <freerdp/channels/rail.h>
#include <freerdp/channels/rdpei.h>
