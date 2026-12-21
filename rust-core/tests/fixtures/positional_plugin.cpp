// Deterministic native plugin used to verify the actual published Mumble ABI
// (positional path: plugin_host::positional via src/plugins.rs).
#include "MumblePlugin.h"
#define EXPORT __attribute__((visibility("default")))
extern "C" {
EXPORT mumble_error_t mumble_init(mumble_plugin_id_t) { return MUMBLE_STATUS_OK; }
EXPORT void mumble_shutdown() {}
EXPORT void mumble_registerAPIFunctions(void *) {}
EXPORT void mumble_releaseResource(const void *) {}
EXPORT mumble_version_t mumble_getAPIVersion() { return {1,2,0}; }
EXPORT MumbleStringWrapper mumble_getName() { return {"Fixture",7,false}; }
EXPORT MumbleStringWrapper mumble_getPositionalDataContextPrefix() { return {"SharedGame",10,false}; }
EXPORT uint8_t mumble_initPositionalData(const char *const *, const uint64_t *, size_t) { return MUMBLE_PDEC_OK; }
EXPORT void mumble_shutdownPositionalData() {}
EXPORT bool mumble_fetchPositionalData(float *avatar,float *front,float *top,float *camera,float *cameraFront,float *cameraTop,const char **context,const char **identity) {
    avatar[0]=1;avatar[1]=2;avatar[2]=3; camera[0]=4;camera[1]=5;camera[2]=6;
    for (int i=0;i<3;++i) { front[i]=cameraFront[i]=(i==2?1:0); top[i]=cameraTop[i]=(i==1?1:0); }
    *context="world";*identity="player";return true;
}
}
