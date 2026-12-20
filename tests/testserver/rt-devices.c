/**
 * rt-server's module for drives (rdpdr) and location: none yet (rt-server.h). Licensed as rt-server.c
 * (Apache-2.0).
 */
#include "rt-server.h"

const rtModule rt_devices_module = {
	.name = "devices",
	.words = "drive location",
};
