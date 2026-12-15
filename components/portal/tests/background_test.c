/* Checks the autostart entries and the matching of windows to applications.
 * "exec ARG..." as arguments prints the Exec value for ARG... */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "app_match.h"
#include "autostart.h"
#include "string_util.h"

static int failures, checks;

#define CHECK(cond, ...) do { \
	checks++; \
	if (!(cond)) { \
		failures++; \
		fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__); \
		fprintf(stderr, __VA_ARGS__); \
		fprintf(stderr, "\n"); \
	} \
} while (0)

static char root[4096];

static char *read_file(const char *path) {
	static char text[8192];
	FILE *file = fopen(path, "r");
	if (file == NULL) {
		return NULL;
	}
	text[fread(text, 1, sizeof(text) - 1, file)] = '\0';
	fclose(file);
	return text;
}

static void write_file(const char *path, const char *text) {
	FILE *file = fopen(path, "w");
	if (file == NULL || fputs(text, file) < 0 || fclose(file) != 0) {
		perror(path);
		exit(1);
	}
}

static void test_app_id(void) {
	static const char *const valid[] = {
		"org.gnome.World.PikaBackup", "a.b", "org.example.App-1", "snap.name", "org.7zip.App_x",
	};
	static const char *const invalid[] = {
		"", ".", "..", "firefox", ".org.example", "org.example.", "org..example", "../../.bashrc",
		"org.example/App", "/etc/passwd", "org.ex-ample.App", "org.example.App\n", "org.example.App desktop",
		"org.example.\xc3\xa9", "org.example.App;", "org.example.%s",
	};
	for (size_t i = 0; i < sizeof(valid) / sizeof(*valid); i++) {
		CHECK(xdpw_app_id_is_valid(valid[i]), "refused %s", valid[i]);
	}
	for (size_t i = 0; i < sizeof(invalid) / sizeof(*invalid); i++) {
		CHECK(!xdpw_app_id_is_valid(invalid[i]), "accepted \"%s\"", invalid[i]);
	}
	char id[300];
	memset(id, 'a', sizeof(id));
	id[1] = '.';
	id[255] = '\0';
	CHECK(xdpw_app_id_is_valid(id), "refused 255 characters");
	CHECK(xdpw_autostart_disable(id) == -EINVAL, "accepted a file name that is too long");
	id[255] = 'a';
	id[256] = '\0';
	CHECK(!xdpw_app_id_is_valid(id), "accepted 256 characters");
}

static void check_exec(const char *arg, const char *expected) {
	char *argv[] = {"run", (char *)arg, NULL};
	char *exec = xdpw_autostart_exec(argv);
	CHECK(exec != NULL && strncmp(exec, "run ", 4) == 0 && strcmp(exec + 4, expected) == 0,
		"%s: got %s, expected run %s", arg, exec != NULL ? exec : "NULL", expected);
	free(exec);
}

static void check_exec_refused(char *const *argv, const char *what) {
	errno = 0;
	char *exec = xdpw_autostart_exec(argv);
	CHECK(exec == NULL && errno == EINVAL, "accepted %s", what);
	free(exec);
}

static void test_exec(void) {
	check_exec("--command=pika-backup", "--command=pika-backup");
	check_exec("org.gnome.World.PikaBackup", "org.gnome.World.PikaBackup");
	check_exec("", "\"\"");
	check_exec("two words", "\"two words\"");
	check_exec("a;b", "\"a;b\"");
	check_exec("it's", "\"it's\"");
	check_exec("~/#x", "\"~/#x\"");
	check_exec("50%", "50%%");
	check_exec("%U %%", "\"%%U %%%%\"");
	check_exec("a\"b", "\"a\\\\\"b\"");
	check_exec("`id`", "\"\\\\`id\\\\`\"");
	check_exec("$HOME", "\"\\\\$HOME\"");
	check_exec("a\\b", "\"a\\\\\\\\b\"");
	check_exec("\xc3\xa9", "\"\xc3\xa9\"");

	check_exec_refused(NULL, "no command line");
	char *many[200];
	for (size_t i = 0; i < 199; i++) {
		many[i] = "x";
	}
	many[199] = NULL;
	check_exec_refused(many, "199 arguments");
	static char *bad[][3] = {
		{NULL}, {"", NULL}, {"-x", NULL}, {" x", NULL}, {"A=b", "x", NULL},
		{"x", "a\nExec=evil", NULL}, {"x\n", NULL}, {"x", "\r", NULL}, {"x", "\t", NULL}, {"x", "\x7f", NULL},
	};
	for (size_t i = 0; i < sizeof(bad) / sizeof(*bad); i++) {
		check_exec_refused(bad[i], bad[i][0] != NULL ? bad[i][0] : "an empty command line");
	}
}

static void test_files(void) {
	static const char id[] = "org.example.App";
	char *config = format_str("%s/new/config", root);
	char *dir = format_str("%s/autostart", config);
	char *path = format_str("%s/%s.desktop", dir, id);
	char *victim = format_str("%s/victim", root);
	setenv("XDG_CONFIG_HOME", config, 1);
	char *argv[] = {"flatpak", "run", "--command=/bin/a b", (char *)id, NULL};

	CHECK(xdpw_autostart_disable(id) == 0, "disabling what is not there fails");
	CHECK(access(config, F_OK) != 0, "disabling makes directories");
	CHECK(xdpw_autostart_enable(id, argv, false) == 0, "enable");
	char *text = read_file(path);
	const char *expected = "[Desktop Entry]\nType=Application\nName=org.example.App\n"
		"X-XDP-Autostart=org.example.App\nExec=flatpak run \"--command=/bin/a b\" org.example.App\n";
	CHECK(text != NULL && strcmp(text, expected) == 0, "entry:\n%s", text != NULL ? text : "none");
	struct stat st;
	CHECK(stat(path, &st) == 0 && (st.st_mode & 0777) == 0644, "mode %o", st.st_mode);

	CHECK(xdpw_autostart_enable(id, argv, true) == 0, "enable again");
	text = read_file(path);
	CHECK(text != NULL && strstr(text, "\nDBusActivatable=true\n") != NULL, "no DBusActivatable");

	// A refused call leaves the entry as it was
	char *bad[] = {"x", "a\nb", NULL};
	CHECK(xdpw_autostart_enable(id, bad, false) == -EINVAL, "accepted a line break");
	text = read_file(path);
	CHECK(text != NULL && strstr(text, "\nDBusActivatable=true\n") != NULL, "a refused call changed the entry");

	// Neither call follows a symbolic link
	write_file(victim, "keep");
	CHECK(unlink(path) == 0 && symlink(victim, path) == 0, "symlink");
	CHECK(xdpw_autostart_enable(id, argv, false) == 0, "enable over a link");
	text = read_file(victim);
	CHECK(text != NULL && strcmp(text, "keep") == 0, "wrote through a link");
	CHECK(lstat(path, &st) == 0 && S_ISREG(st.st_mode), "the link is still there");
	CHECK(unlink(path) == 0 && symlink(victim, path) == 0, "symlink");
	CHECK(xdpw_autostart_disable(id) == 0 && access(victim, F_OK) == 0, "disable removed a link's target");
	CHECK(lstat(path, &st) != 0, "disable left the entry");

	// ../../victim as an ID
	char *entry = format_str("%s/victim.desktop", root);
	write_file(entry, "keep");
	CHECK(xdpw_autostart_disable("../../../victim") == -EINVAL && access(entry, F_OK) == 0, "left the directory");
	CHECK(xdpw_autostart_enable("../../../victim", argv, false) == -EINVAL, "left the directory");
	text = read_file(entry);
	CHECK(text != NULL && strcmp(text, "keep") == 0, "left the directory");

	// Errors are reported and leave no temporary file
	CHECK(mkdir(path, 0755) == 0, "mkdir");
	CHECK(xdpw_autostart_enable(id, argv, false) < 0, "replaced a directory");
	CHECK(rmdir(path) == 0 && rmdir(dir) == 0, "files are left in %s", dir);

	// A relative XDG_CONFIG_HOME is ignored
	setenv("XDG_CONFIG_HOME", "relative", 1);
	setenv("HOME", root, 1);
	CHECK(xdpw_autostart_enable(id, argv, false) == 0, "enable under HOME");
	char *home_path = format_str("%s/.config/autostart/%s.desktop", root, id);
	CHECK(access(home_path, F_OK) == 0 && access("relative", F_OK) != 0, "not in ~/.config/autostart");

	free(home_path);
	free(entry);
	free(victim);
	free(path);
	free(dir);
	free(config);
}

static void test_windows(void) {
	char *applications = format_str("%s/applications", root);
	char *path = format_str("%s/org.example.Viewer.desktop", applications);
	CHECK(mkdir(applications, 0755) == 0, "mkdir");
	write_file(path, "[Other]\nStartupWMClass=wrong\n[Desktop Entry]\nName=x\n"
		"StartupWMClassX=wrong\nStartupWMClass = viewer-bin\r\n[Desktop Action a]\nStartupWMClass=wrong\n");
	setenv("XDG_DATA_HOME", "/nonexistent", 1);
	char *dirs = format_str("relative:/nonexistent::%s", root);
	setenv("XDG_DATA_DIRS", dirs, 1);
	char *wm_class = xdpw_app_startup_wm_class("org.example.Viewer");
	CHECK(wm_class != NULL && strcmp(wm_class, "viewer-bin") == 0, "%s", wm_class != NULL ? wm_class : "NULL");
	CHECK(xdpw_app_startup_wm_class("org.example.None") == NULL, "a class without an entry");
	CHECK(xdpw_app_startup_wm_class("../org.example.Viewer") == NULL, "left the directory");

	CHECK(xdpw_app_owns_window("org.example.Viewer", wm_class, "Viewer-Bin"), "WM class");
	CHECK(xdpw_app_owns_window("org.example.Viewer", NULL, "org.example.Viewer"), "same ID");
	CHECK(xdpw_app_owns_window("org.example.Viewer", NULL, "org.example.Viewer.Page"), "longer ID");
	CHECK(xdpw_app_owns_window("com.discordapp.Discord", NULL, "discord"), "last element");
	CHECK(!xdpw_app_owns_window("org.example.Viewer", NULL, "org.example.Viewer2"), "another application");
	CHECK(!xdpw_app_owns_window("org.example.Viewer", "", ""), "a window without an ID");
	free(wm_class);
	free(dirs);
	free(path);
	free(applications);
}

int main(int argc, char *argv[]) {
	if (argc > 2 && strcmp(argv[1], "exec") == 0) {
		char *exec = xdpw_autostart_exec(argv + 2);
		if (exec == NULL) {
			return 1;
		}
		puts(exec);
		return 0;
	}

	// In the build directory
	char name[] = "background-test-XXXXXX";
	char cwd[2048];
	if (getcwd(cwd, sizeof(cwd)) == NULL || mkdtemp(name) == NULL) {
		perror("background-test");
		return 1;
	}
	snprintf(root, sizeof(root), "%s/%s", cwd, name);
	test_app_id();
	test_exec();
	test_files();
	test_windows();
	if (failures > 0) {
		fprintf(stderr, "%d of %d checks failed; files are in %s\n", failures, checks, root);
		return 1;
	}
	printf("%d checks passed\n", checks);
	char *clean = format_str("rm -rf '%s'", root);
	int ret = system(clean);
	free(clean);
	return ret == 0 ? 0 : 1;
}
