/**
 * rt-server's module for the display (disp) and the pointer (pointer PDUs, the mouse
 * cursor channel): none yet (rt-server.h). Licensed as rt-server.c (Apache-2.0).
 */
#include "rt-server.h"

const rtModule rt_display_module = {
	.name = "display",
	.words = "disp cursor",
};
