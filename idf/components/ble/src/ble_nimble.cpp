// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// The **nimBLE binding** - the real `Host`, on a chip.
//
// This is the component's one place that touches the nimBLE API and FreeRTOS, exactly as a
// driver's bus header touches IDF. It compiles only when the application enables the host
// (`CONFIG_BT_NIMBLE_ENABLED`), and the host test never sees it: `test/ble_host.hpp` stands a fake
// behind the same seam instead.
//
// BUILD-VALIDATED, NOT YET RUN: the file compiles and links into an application built with
// `CONFIG_BT_NIMBLE_ENABLED` on the ESP32-P4 (`idf.py build`, ESP-IDF v5.5.5), which is what proves
// the nimBLE API calls and the GATT table's structure. What no build can prove is the behaviour — that
// advertising is seen, that a phone connects, and that a read, a write and a notification each
// round-trip — because nimBLE needs the controller behind it: on this board the radio reached over
// SDIO through `esp_hosted`. That takes hardware, and the first phone to connect is the test.

#include "ble_nimble.hpp"

#if defined(CONFIG_BT_NIMBLE_ENABLED)

#include <esp_err.h>

#include <host/ble_att.h>
#include <host/ble_gap.h>
#include <host/ble_gatt.h>
#include <host/ble_hs.h>
#include <host/ble_hs_adv.h>
#include <host/ble_hs_mbuf.h>
#include <host/ble_uuid.h>
#include <nimble/nimble_port.h>
#include <nimble/nimble_port_freertos.h>
#include <os/os_mbuf.h>
#include <services/gap/ble_svc_gap.h>
#include <services/gatt/ble_svc_gatt.h>

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace ble {

struct NimbleHost::Impl {
    struct Char {
        Uuid uuid;
        std::uint32_t properties = 0;
        std::vector<std::uint8_t> value;
        Host::WriteCallback on_write = nullptr;
        void* context = nullptr;
    };
    struct Svc {
        Uuid uuid;
        std::vector<std::uint32_t> characteristics;  // seam handles, in add order
    };

    bool started = false;
    std::string device_name;
    ble_uuid_any_t advertised{};
    std::uint16_t conn_handle = BLE_HS_CONN_HANDLE_NONE;

    /// The product's link callback, and the argument it is called with — stored here because the stack's
    /// own callback is a free function and this is the object it reaches.
    Host::LinkCallback on_link = nullptr;
    void* on_link_context = nullptr;

    std::vector<Svc> services;
    std::vector<Char> chars;

    // Owned storage the nimBLE definitions point into. Sized once in build_definitions(), indexed
    // by (seam handle - 1), and never resized again: a moved vector would leave the stack with
    // dangling pointers.
    std::vector<ble_uuid_any_t> svc_uuid_storage;
    std::vector<ble_uuid_any_t> chr_uuid_storage;
    std::vector<std::vector<ble_gatt_chr_def>> chr_defs;
    std::vector<ble_gatt_svc_def> svc_defs;
    std::vector<std::uint16_t> val_handles;
};

namespace {

/// The one host the stack has: nimBLE is a singleton, so its C callbacks reach the instance here.
NimbleHost::Impl* g_active = nullptr;

// Used by start_advertising() and build_definitions() below, defined further down.
int gap_event(struct ble_gap_event* event, void* arg);
int access_cb(std::uint16_t conn_handle, std::uint16_t attr_handle,
              struct ble_gatt_access_ctxt* ctxt, void* arg);

ble_uuid_any_t make_uuid(const Uuid& uuid) {
    ble_uuid_any_t out{};
    ble_uuid_init_from_buf(&out, uuid.bytes(), uuid.width());
    return out;
}

void start_advertising(NimbleHost::Impl& s) {
    struct ble_hs_adv_fields fields{};
    fields.flags = BLE_HS_ADV_F_DISC_GEN | BLE_HS_ADV_F_BREDR_UNSUP;

    if (s.advertised.u.type == BLE_UUID_TYPE_16) {
        fields.uuids16 = &s.advertised.u16;
        fields.num_uuids16 = 1;
        fields.uuids16_is_complete = 1;
    } else if (s.advertised.u.type == BLE_UUID_TYPE_128) {
        fields.uuids128 = &s.advertised.u128;
        fields.num_uuids128 = 1;
        fields.uuids128_is_complete = 1;
    }

    if (ble_gap_adv_set_fields(&fields) != 0) {
        return;
    }

    struct ble_gap_adv_params params{};
    params.conn_mode = BLE_GAP_CONN_MODE_UND;
    params.disc_mode = BLE_GAP_DISC_MODE_GEN;
    ble_gap_adv_start(BLE_OWN_ADDR_PUBLIC, nullptr, BLE_HS_FOREVER, &params, &gap_event, &s);
}

void build_definitions(NimbleHost::Impl& s) {
    const std::size_t char_count = s.chars.size();

    // Size every backing store before any address is taken.
    s.svc_uuid_storage.assign(s.services.size(), ble_uuid_any_t{});
    s.chr_uuid_storage.assign(char_count, ble_uuid_any_t{});
    s.val_handles.assign(char_count, 0);
    s.chr_defs.clear();
    s.chr_defs.resize(s.services.size());
    s.svc_defs.assign(s.services.size() + 1, ble_gatt_svc_def{});  // + the null terminator

    for (std::size_t i = 0; i < s.services.size(); ++i) {
        s.svc_uuid_storage[i] = make_uuid(s.services[i].uuid);
    }
    for (std::size_t k = 0; k < char_count; ++k) {
        s.chr_uuid_storage[k] = make_uuid(s.chars[k].uuid);
    }

    for (std::size_t i = 0; i < s.services.size(); ++i) {
        const auto& own = s.services[i].characteristics;
        auto& defs = s.chr_defs[i];
        defs.assign(own.size() + 1, ble_gatt_chr_def{});  // + the null terminator

        for (std::size_t j = 0; j < own.size(); ++j) {
            const std::uint32_t handle = own[j];
            auto& def = defs[j];
            def.uuid = &s.chr_uuid_storage[handle - 1].u;
            def.access_cb = &access_cb;
            // The seam handle travels as the callback argument, so an access finds its row.
            def.arg = reinterpret_cast<void*>(static_cast<std::uintptr_t>(handle));
            // `Property` is the GATT flag value itself, so it passes through unchanged.
            def.flags = s.chars[handle - 1].properties;
            def.min_key_size = 0;
            def.val_handle = &s.val_handles[handle - 1];
        }

        s.svc_defs[i].type = BLE_GATT_SVC_TYPE_PRIMARY;
        s.svc_defs[i].uuid = &s.svc_uuid_storage[i].u;
        s.svc_defs[i].characteristics = defs.data();
    }
    // svc_defs.back() stays zeroed: type 0 terminates the array.
}

int gap_event(struct ble_gap_event* event, void* arg) {
    auto* s = static_cast<NimbleHost::Impl*>(arg);
    if (s == nullptr) {
        s = g_active;
    }
    if (s == nullptr) {
        return 0;
    }

    switch (event->type) {
        case BLE_GAP_EVENT_CONNECT:
            if (event->connect.status == 0) {
                s->conn_handle = event->connect.conn_handle;
                if (s->on_link != nullptr) {
                    s->on_link(s->on_link_context, true);
                }
            } else {
                start_advertising(*s);  // a failed connection leaves the device unadvertised
            }
            return 0;
        case BLE_GAP_EVENT_DISCONNECT:
            s->conn_handle = BLE_HS_CONN_HANDLE_NONE;
            if (s->on_link != nullptr) {
                s->on_link(s->on_link_context, false);
            }
            start_advertising(*s);  // stay reachable across a dropped link
            return 0;
        default:
            return 0;
    }
}

int access_cb(std::uint16_t conn_handle, std::uint16_t attr_handle,
              struct ble_gatt_access_ctxt* ctxt, void* arg) {
    (void)conn_handle;
    (void)attr_handle;

    auto* s = g_active;
    if (s == nullptr) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    const auto handle = static_cast<std::uint32_t>(reinterpret_cast<std::uintptr_t>(arg));
    if (handle == 0 || handle > s->chars.size()) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    auto& characteristic = s->chars[handle - 1];

    switch (ctxt->op) {
        case BLE_GATT_ACCESS_OP_READ_CHR:
            if (!characteristic.value.empty() &&
                os_mbuf_append(ctxt->om, characteristic.value.data(),
                               static_cast<std::uint16_t>(characteristic.value.size())) != 0) {
                return BLE_ATT_ERR_INSUFFICIENT_RES;
            }
            return 0;

        case BLE_GATT_ACCESS_OP_WRITE_CHR: {
            // BLE's largest attribute is 512 bytes; a write cannot exceed it.
            std::uint8_t buffer[512];
            std::uint16_t length = 0;
            if (ble_hs_mbuf_to_flat(ctxt->om, buffer, sizeof(buffer), &length) != 0) {
                return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
            }
            if (length == 0) {
                characteristic.value.clear();
            } else {
                characteristic.value.assign(buffer, buffer + length);
            }
            if (characteristic.on_write != nullptr) {
                characteristic.on_write(characteristic.context, handle, buffer, length);
            }
            return 0;
        }

        default:
            return BLE_ATT_ERR_UNLIKELY;
    }
}

void on_sync() {
    if (g_active != nullptr) {
        start_advertising(*g_active);
    }
}

void on_reset(int reason) {
    (void)reason;
    if (g_active != nullptr) {
        g_active->conn_handle = BLE_HS_CONN_HANDLE_NONE;
    }
}

void host_task(void* param) {
    (void)param;
    nimble_port_run();  // returns once nimble_port_stop() is called
    nimble_port_freertos_deinit();
}

}  // namespace

NimbleHost::NimbleHost() : impl_(new Impl()) {}

NimbleHost::~NimbleHost() {
    stop();
    delete impl_;
}

bool NimbleHost::start(const char* device_name, const Uuid& advertised_service) {
    if (impl_->started) {
        return false;
    }
    impl_->device_name = device_name != nullptr ? device_name : "";
    impl_->advertised = make_uuid(advertised_service);
    g_active = impl_;

    build_definitions(*impl_);

    if (nimble_port_init() != ESP_OK) {
        g_active = nullptr;
        return false;
    }
    ble_svc_gap_init();
    ble_svc_gatt_init();

    if (ble_gatts_count_cfg(impl_->svc_defs.data()) != 0) {
        return false;
    }
    if (ble_gatts_add_svcs(impl_->svc_defs.data()) != 0) {
        return false;
    }

    ble_svc_gap_device_name_set(impl_->device_name.c_str());

    ble_hs_cfg.reset_cb = &on_reset;
    ble_hs_cfg.sync_cb = &on_sync;

    nimble_port_freertos_init(&host_task);
    impl_->started = true;
    return true;
}

std::uint32_t NimbleHost::add_service(const Uuid& service) {
    if (impl_->started) {
        return 0;
    }
    for (std::size_t i = 0; i < impl_->services.size(); ++i) {
        if (impl_->services[i].uuid == service) {
            return static_cast<std::uint32_t>(i + 1);
        }
    }
    Impl::Svc entry;
    entry.uuid = service;
    impl_->services.push_back(entry);
    return static_cast<std::uint32_t>(impl_->services.size());
}

std::uint32_t NimbleHost::add_characteristic(std::uint32_t service, const Uuid& uuid,
                                             std::uint32_t properties) {
    if (impl_->started || service == 0 || service > impl_->services.size()) {
        return 0;
    }
    Impl::Char entry;
    entry.uuid = uuid;
    entry.properties = properties;
    impl_->chars.push_back(entry);
    const auto handle = static_cast<std::uint32_t>(impl_->chars.size());
    impl_->services[service - 1].characteristics.push_back(handle);
    return handle;
}

bool NimbleHost::set_value(std::uint32_t characteristic, const std::uint8_t* data,
                           std::size_t size, bool notify) {
    if (characteristic == 0 || characteristic > impl_->chars.size()) {
        return false;
    }
    auto& entry = impl_->chars[characteristic - 1];
    if (size == 0) {
        entry.value.clear();
    } else {
        entry.value.assign(data, data + size);
    }

    if (!notify) {
        return true;
    }
    if (impl_->conn_handle == BLE_HS_CONN_HANDLE_NONE ||
        characteristic - 1 >= impl_->val_handles.size()) {
        return true;  // nothing subscribed yet; the value waits for the next read
    }

    struct os_mbuf* om = ble_hs_mbuf_from_flat(data, static_cast<std::uint16_t>(size));
    if (om == nullptr) {
        return false;
    }
    if (ble_gatts_notify_custom(impl_->conn_handle, impl_->val_handles[characteristic - 1], om) !=
        0) {
        os_mbuf_free_chain(om);
        return false;
    }
    return true;
}

void NimbleHost::on_write(std::uint32_t characteristic, void* context, WriteCallback callback) {
    if (characteristic == 0 || characteristic > impl_->chars.size()) {
        return;
    }
    impl_->chars[characteristic - 1].on_write = callback;
    impl_->chars[characteristic - 1].context = context;
}

void NimbleHost::on_link(void* context, LinkCallback callback) {
    if (impl_ == nullptr) {
        return;
    }
    impl_->on_link = callback;
    impl_->on_link_context = context;
}

void NimbleHost::stop() {
    if (impl_ == nullptr || !impl_->started) {
        return;
    }
    ble_gap_adv_stop();
    nimble_port_stop();
    impl_->started = false;
    impl_->conn_handle = BLE_HS_CONN_HANDLE_NONE;
    if (g_active == impl_) {
        g_active = nullptr;
    }
}

}  // namespace ble

#endif  // CONFIG_BT_NIMBLE_ENABLED
