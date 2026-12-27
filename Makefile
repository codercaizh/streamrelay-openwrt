# SPDX-License-Identifier: MIT
# In-tree OpenWrt package for source-fed firmware builds.
include $(TOPDIR)/rules.mk

PKG_NAME:=streamrelay
PKG_VERSION:=0.20.3
PKG_RELEASE:=3
PKG_LICENSE:=MIT
PKG_LICENSE_FILES:=LICENSE
PKG_BUILD_DEPENDS:=luci-base/host
PKG_BUILD_PARALLEL:=1
RUST_PREFER_DYNAMIC:=1

include $(INCLUDE_DIR)/package.mk
include $(INCLUDE_DIR)/rust-package.mk

define Package/streamrelay
  SECTION:=net
  CATEGORY:=Network
  TITLE:=StreamRelay video stream transport
  DEPENDS:=@aarch64 $(RUST_PKG_DEPENDS) +ca-bundle
endef

define Package/streamrelay/conffiles
/etc/config/streamrelay
endef

define Package/luci-app-streamrelay
  SECTION:=luci
  CATEGORY:=LuCI
  SUBMENU:=3. Applications
  TITLE:=LuCI for StreamRelay
  DEPENDS:=+luci-base +rpcd +streamrelay
  PKGARCH:=all
endef

define Build/Prepare
	$(INSTALL_DIR) $(PKG_BUILD_DIR)
	$(CP) ./build.rs ./Cargo.toml ./Cargo.lock ./LICENSE ./THIRD_PARTY_NOTICES.md ./src ./vendor ./dist $(PKG_BUILD_DIR)/
	$(CP) ./docs/third-party $(PKG_BUILD_DIR)/third-party
endef

define Build/Compile
	cd "$(PKG_BUILD_DIR)" && \
		($(CARGO_HOST_CONFIG_VARS) $(CARGO) fetch --locked --offline --target $(RUSTC_TARGET_ARCH) || \
		$(CARGO_HOST_CONFIG_VARS) $(CARGO) fetch --locked --target $(RUSTC_TARGET_ARCH))
	$(call Build/Compile/Cargo)
	$(STAGING_DIR_HOSTPKG)/bin/po2lmo "$(PKG_BUILD_DIR)/dist/po/zh_Hans/streamrelay.po" "$(PKG_BUILD_DIR)/streamrelay.zh-cn.lmo"
	test -s "$(PKG_BUILD_DIR)/streamrelay.zh-cn.lmo"
endef

define Package/streamrelay/install
	$(INSTALL_DIR) $(1)/usr/bin $(1)/usr/libexec $(1)/etc/init.d $(1)/etc/config
	$(INSTALL_BIN) $(PKG_INSTALL_DIR)/bin/streamrelay $(1)/usr/bin/streamrelay
	$(INSTALL_BIN) $(PKG_BUILD_DIR)/dist/streamrelay-launch $(1)/usr/libexec/streamrelay-launch
	$(INSTALL_BIN) $(PKG_BUILD_DIR)/dist/streamrelay.init $(1)/etc/init.d/streamrelay
	$(INSTALL_CONF) $(PKG_BUILD_DIR)/dist/streamrelay.config $(1)/etc/config/streamrelay
	$(INSTALL_DIR) $(1)/lib/upgrade/keep.d
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/dist/streamrelay.keep $(1)/lib/upgrade/keep.d/streamrelay
	$(INSTALL_DIR) $(1)/usr/share/licenses/streamrelay
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/LICENSE $(1)/usr/share/licenses/streamrelay/LICENSE
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/THIRD_PARTY_NOTICES.md $(1)/usr/share/licenses/streamrelay/
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/vendor/kcp/LICENSE $(1)/usr/share/licenses/streamrelay/KCP-LICENSE
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/third-party/* $(1)/usr/share/licenses/streamrelay/
endef

define Package/luci-app-streamrelay/install
	$(INSTALL_DIR) $(1)/www/luci-static/resources/view $(1)/usr/share/luci/menu.d $(1)/usr/share/rpcd/acl.d $(1)/usr/libexec/rpcd $(1)/usr/lib/lua/luci/i18n
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/dist/streamrelay.js $(1)/www/luci-static/resources/view/streamrelay_v020_3_3.js
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/dist/streamrelay-menu.json $(1)/usr/share/luci/menu.d/luci-app-streamrelay.json
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/dist/luci-app-streamrelay.json $(1)/usr/share/rpcd/acl.d/luci-app-streamrelay.json
	$(INSTALL_BIN) $(PKG_BUILD_DIR)/dist/streamrelay-rpc $(1)/usr/libexec/rpcd/streamrelay
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/streamrelay.zh-cn.lmo $(1)/usr/lib/lua/luci/i18n/
	$(INSTALL_DIR) $(1)/usr/share/licenses/luci-app-streamrelay
	$(INSTALL_DATA) $(PKG_BUILD_DIR)/LICENSE $(1)/usr/share/licenses/luci-app-streamrelay/
endef

define Package/streamrelay/postinst
#!/bin/sh
[ -n "$${IPKG_INSTROOT:-$${PKG_INSTROOT:-}}" ] && exit 0
# A fresh install has no old key yet; a missing key must not fail package install.
/usr/libexec/streamrelay-launch --migrate-key >/dev/null 2>&1 || true
exit 0
endef

# Refresh LuCI and register the RPC plugin on a live installation.
define Package/luci-app-streamrelay/postinst
#!/bin/sh
[ -n "$${IPKG_INSTROOT}" ] && exit 0
rm -f /tmp/luci-indexcache.*
rm -rf /tmp/luci-modulecache/
[ ! -x /etc/init.d/rpcd ] || /etc/init.d/rpcd reload >/dev/null 2>&1 || true
exit 0
endef

$(eval $(call BuildPackage,streamrelay))
$(eval $(call BuildPackage,luci-app-streamrelay))
