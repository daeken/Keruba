// SPDX-License-Identifier: MIT
__thread volatile int plugin_tls = 37;
int probe_plugin(int value) {
    plugin_tls += value;
    return plugin_tls;
}
