// SPDX-License-Identifier: GPL-3.0-only
//! Native Linux hardware inventory, telemetry, and tuning controls for CorePilot.

pub mod bios_registers;
pub mod board_inventory;
pub mod controller;
pub mod dell;
pub mod firmware;
pub mod gpu_boost;
pub mod gpu_target;
pub mod hardware;
pub mod ifr;
pub mod lact_client;
pub mod memory_ifr;
pub mod memory_rom;
pub mod memory_timing;
pub mod pci_names;
pub mod peripherals;
pub mod power_owner;
pub mod telemetry;
