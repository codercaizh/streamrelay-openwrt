include $(TOPDIR)/rules.mk

PKG_NAME:=streamrelay
PKG_VERSION:=0.20.3
PKG_RELEASE:=3
PKG_LICENSE:=MIT
PKG_LICENSE_FILES:=LICENSE
PKG_BUILD_DIR:=$(BUILD_DIR)/streamrelay-$(PKG_VERSION)
STREAMRELAY_NOTICES:=CARGO-DEPENDENCIES.txt RUST-COPYRIGHT-library.html MUSL-COPYRIGHT LLVM-LIBUNWIND-LICENSE.txt

include $(INCLUDE_DIR)/package.mk

define Package/streamrelay
  SECTION:=net
  CATEGORY:=Network
  TITLE:=StreamRelay video stream transport
  DEPENDS:=+libc +ca-bundle
endef

define Package/streamrelay/description
  Source and receiver for authorized MPEG-TS HTTP streams over KCP.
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

define Package/luci-app-streamrelay/description
  LuCI configuration and telemetry for StreamRelay (English and Simplified Chinese).
endef

define Build/Prepare
	mkdir -p $(PKG_BUILD_DIR)
	$(CP) ./files/LICENSE $(PKG_BUILD_DIR)/LICENSE
endef

# The runner builds the Rust binary with the same SDK's target compiler before
# invoking the packaging phase. No host-built executable is installed.
define Build/Compile
	test -x ./files/streamrelay
	test -s ./files/streamrelay.zh-cn.lmo
	$(foreach notice,$(STREAMRELAY_NOTICES),test -s ./files/$(notice) &&) true
endef

define Package/streamrelay/install
	$(INSTALL_DIR) $(1)/usr/bin $(1)/usr/libexec $(1)/etc/init.d $(1)/etc/config
	$(INSTALL_BIN) ./files/streamrelay $(1)/usr/bin/streamrelay
	$(INSTALL_BIN) ./files/streamrelay-launch $(1)/usr/libexec/streamrelay-launch
	$(INSTALL_BIN) ./files/streamrelay.init $(1)/etc/init.d/streamrelay
	$(INSTALL_CONF) ./files/streamrelay.config $(1)/etc/config/streamrelay
	$(INSTALL_DIR) $(1)/lib/upgrade/keep.d
	$(INSTALL_DATA) ./files/streamrelay.keep $(1)/lib/upgrade/keep.d/streamrelay
	$(INSTALL_DIR) $(1)/usr/share/licenses/streamrelay
	$(INSTALL_DATA) ./files/LICENSE $(1)/usr/share/licenses/streamrelay/LICENSE
	$(INSTALL_DATA) ./files/THIRD_PARTY_NOTICES.md $(1)/usr/share/licenses/streamrelay/THIRD_PARTY_NOTICES.md
	$(INSTALL_DATA) ./files/KCP-LICENSE $(1)/usr/share/licenses/streamrelay/KCP-LICENSE
	$(INSTALL_DATA) $(addprefix ./files/,$(STREAMRELAY_NOTICES)) $(1)/usr/share/licenses/streamrelay/
endef

define Package/luci-app-streamrelay/install
	$(INSTALL_DIR) $(1)/www/luci-static/resources/view $(1)/usr/share/luci/menu.d $(1)/usr/share/rpcd/acl.d $(1)/usr/libexec/rpcd $(1)/usr/lib/lua/luci/i18n
	$(INSTALL_DATA) ./files/streamrelay.js $(1)/www/luci-static/resources/view/streamrelay_v020_3_3.js
	$(INSTALL_DATA) ./files/streamrelay-menu.json $(1)/usr/share/luci/menu.d/luci-app-streamrelay.json
	$(INSTALL_DATA) ./files/luci-app-streamrelay.json $(1)/usr/share/rpcd/acl.d/luci-app-streamrelay.json
	$(INSTALL_BIN) ./files/streamrelay-rpc $(1)/usr/libexec/rpcd/streamrelay
	$(INSTALL_DATA) ./files/streamrelay.zh-cn.lmo $(1)/usr/lib/lua/luci/i18n/streamrelay.zh-cn.lmo
	$(INSTALL_DIR) $(1)/usr/share/licenses/luci-app-streamrelay
	$(INSTALL_DATA) ./files/LICENSE $(1)/usr/share/licenses/luci-app-streamrelay/LICENSE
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
