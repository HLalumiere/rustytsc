/* Headers exposed to Rust. Keep the list in sync with what crates/freerdp wraps. */
#include <winpr/winpr.h>
#include <winpr/wtypes.h>
#include <winpr/synch.h>
#include <winpr/wlog.h>
#include <winpr/ssl.h>

#include <freerdp/version.h>
#include <freerdp/freerdp.h>
#include <freerdp/settings.h>
#include <freerdp/session.h>
#include <freerdp/transport_io.h>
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
#include <freerdp/codecs.h>
#include <freerdp/codec/planar.h>
#include <freerdp/codec/clear.h>
#include <freerdp/codec/progressive.h>
#include <freerdp/codec/rfx.h>
#include <freerdp/codec/h264.h>
#include <freerdp/primitives.h>
#include <freerdp/crypto/certificate_data.h>

#include <freerdp/client/channels.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/client/file.h>
#include <freerdp/client/cliprdr.h>
#include <freerdp/client/disp.h>
#include <freerdp/client/rdpsnd.h>
#include <freerdp/codec/audio.h>
#include <freerdp/client/rdpgfx.h>
#include <freerdp/client/rail.h>
#include <freerdp/client/rdpei.h>
#include <freerdp/client/encomsp.h>
#include <freerdp/client/geometry.h>
#include <freerdp/client/video.h>
#include <freerdp/channels/location.h>
#include <freerdp/client/location.h>
#include <freerdp/client/client_cliprdr_file.h>
#include <freerdp/utils/cliprdr_utils.h>
#include <winpr/clipboard.h>

#include <freerdp/channels/cliprdr.h>
#include <freerdp/channels/disp.h>
#include <freerdp/channels/rdpgfx.h>
#include <freerdp/channels/rail.h>
#include <freerdp/channels/rdpei.h>
/* Since FreeRDP 3.33 (its UDP client); the system FreeRDP may be older. */
#if __has_include(<freerdp/multitransport.h>)
#include <freerdp/multitransport.h>
#endif
