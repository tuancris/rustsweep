# dmgbuild settings for RustSweep; see packaging/macos/build-dmg.sh.
files = [defines["app"]]
symlinks = {"Applications": "/Applications"}
icon_locations = {"RustSweep.app": (150, 126), "Applications": (430, 126)}
background = defines["background"]
icon = defines["icon"]
window_rect = ((180, 150), (580, 290))
icon_size = 96
text_size = 14
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
format = "UDZO"
