#undef NDEBUG
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xkbcommon/xkbcommon.h>

#include "shortcut_store.h"

static void test_parse(void) {
	struct xdpw_shortcut_store store;
	assert(xdpw_shortcut_store_parse(&store, ""));
	assert(store.len == 0);

	assert(xdpw_shortcut_store_parse(&store,
		"# tessel-global-shortcuts 1\n"
		"\n"
		"org.example.Chat\ttalk\tv\t1\tv\tPush to talk\n"
		"org.example.Chat\tmute\t\t0\tCTRL+m\tMute\\tthe \\\\ mic\\n\n"
		"too\tfew\tfields\n"
		"org.example.Chat\tmany\tv\t1\tv\tx\ty\n"
		"\ttalk\tv\t1\tv\tno application\n"
		"org.example.Chat\t\tv\t1\tv\tno ID\n"
		"org.example.Game\ttalk\tF9\t0\t\t\n"
		"org.example.Chat\ttalk\tb\t0\tv\tPush to talk")); // no newline at the end
	assert(store.len == 3);
	const struct xdpw_stored_shortcut *talk = xdpw_shortcut_store_find(&store, "org.example.Chat", "talk");
	assert(talk != NULL && strcmp(talk->trigger, "b") == 0 && !talk->pass); // the last line wins
	const struct xdpw_stored_shortcut *mute = xdpw_shortcut_store_find(&store, "org.example.Chat", "mute");
	assert(mute != NULL && mute->trigger[0] == '\0' && strcmp(mute->suggested, "CTRL+m") == 0);
	assert(strcmp(mute->description, "Mute\tthe \\ mic\n") == 0);
	assert(xdpw_shortcut_store_find(&store, "org.example.Game", "mute") == NULL);
	char *escaped = xdpw_shortcut_escape(mute->description);
	assert(strcmp(escaped, "Mute\\tthe \\\\ mic\\n") == 0);
	free(escaped);
	xdpw_shortcut_store_finish(&store);

	assert(xdpw_shortcut_store_load(&store, "/nonexistent/global-shortcuts") == 0);
	assert(store.len == 0);
}

static void check_trigger(const char *trigger, uint32_t keysym, uint32_t modifiers, const char *description) {
	uint32_t got_keysym = 0, got_modifiers = 0;
	bool valid = xdpw_trigger_parse(trigger, &got_keysym, &got_modifiers);
	char *got = xdpw_trigger_describe(trigger);
	printf("%s: %d %#x %u %s\n", trigger, valid, got_keysym, got_modifiers, got != NULL ? got : "-");
	assert(valid == (description != NULL));
	if (valid) {
		assert(got_keysym == keysym && got_modifiers == modifiers && strcmp(got, description) == 0);
	}
	free(got);
}

static void test_triggers(void) {
	check_trigger("v", XKB_KEY_v, 0, "V");
	check_trigger("CTRL+ALT+v", XKB_KEY_v, XDPW_TRIGGER_CTRL | XDPW_TRIGGER_ALT, "Ctrl+Alt+V");
	check_trigger("shift+Logo+Page_Up", XKB_KEY_Page_Up, XDPW_TRIGGER_SHIFT | XDPW_TRIGGER_LOGO, "Shift+Super+Page Up");
	check_trigger("NUM+KP_1", XKB_KEY_KP_1, 0, "Numpad 1");
	check_trigger("KP_Enter", XKB_KEY_KP_Enter, 0, "Numpad Enter");
	check_trigger("Control_R", XKB_KEY_Control_R, 0, "Right Ctrl");
	check_trigger("f9", XKB_KEY_F9, 0, "F9");
	check_trigger("adiaeresis", XKB_KEY_adiaeresis, 0, "Ä");
	check_trigger("grave", XKB_KEY_grave, 0, "`");
	check_trigger("plus", XKB_KEY_plus, 0, "+");
	check_trigger("XF86AudioMicMute", XKB_KEY_XF86AudioMicMute, 0, "AudioMicMute");
	check_trigger("", 0, 0, NULL);
	check_trigger("CTRL+", 0, 0, NULL);
	check_trigger("HYPER+v", 0, 0, NULL);
	check_trigger("<Control>v", 0, 0, NULL);
}

int main(void) {
	test_parse();
	test_triggers();
	return 0;
}
