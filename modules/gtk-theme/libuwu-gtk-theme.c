/*
 * GTK3 module for the UwU OS session palette.
 *
 * External apps inherit GTK_THEME=UwU-Session. A user stylesheet such as
 * ~/.config/gtk-3.0/gtk.css loads with STYLE_PROVIDER_PRIORITY_USER and
 * overrides theme-level colors. This module adds the generated session
 * palette at USER + 1 and reloads it when the file changes. It keeps one
 * provider and one directory monitor; there is no polling and no work
 * outside palette updates.
 *
 * The session passes the palette location in UWU_GTK_CSS and marks its
 * own apps with uwu.css, independent of GTK_THEME.
 *
 * Build: gcc -shared -fPIC -O2 -Wall -Wextra $(pkg-config --cflags gtk+-3.0) \
 *        -o libuwu-gtk-theme.so libuwu-gtk-theme.c $(pkg-config --libs gtk+-3.0)
 */

#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>

#define PRIORITY (GTK_STYLE_PROVIDER_PRIORITY_USER + 1)
#define ENV_CSS "UWU_GTK_CSS"
#define ENV_THEME "GTK_THEME"
#define THEME_NAME "UwU-Session"

static GtkCssProvider *provider = NULL;
static GdkScreen *screen = NULL;
static char *palette_path = NULL;
static GFile *palette_file = NULL;
static GFileMonitor *palette_monitor = NULL;

static void load_power(void)
{
    char *directory = g_path_get_dirname(palette_path);
    char *path = g_build_filename(directory, "power.status", NULL);
    char *status = NULL;
    if (g_file_get_contents(path, &status, NULL, NULL)) {
        gboolean enabled = g_str_has_prefix(status, "balanced\n");
        g_object_set(gtk_settings_get_default(), "gtk-enable-animations", enabled, NULL);
        g_free(status);
    }
    g_free(path);
    g_free(directory);
}

static void load_cursor(void)
{
    char *directory = g_path_get_dirname(palette_path);
    char *path = g_build_filename(directory, "cursor.theme", NULL);
    char *name = NULL;
    if (g_file_get_contents(path, &name, NULL, NULL)) {
        g_strstrip(name);
        if (*name) g_object_set(gtk_settings_get_default(), "gtk-cursor-theme-name", name, "gtk-cursor-theme-size", 32, NULL);
        g_free(name);
    }
    g_free(path);
    g_free(directory);
}

static void load_palette(void)
{
	GError *error = NULL;
	GtkCssProvider *candidate = gtk_css_provider_new();
	if (!gtk_css_provider_load_from_path(candidate, palette_path, &error)) {
		fprintf(stderr, "UwU GTK palette %s: %s\n", palette_path, error->message);
		g_error_free(error);
		g_object_unref(candidate);
		return;
	}

	gtk_style_context_add_provider_for_screen(screen, GTK_STYLE_PROVIDER(candidate), PRIORITY);
	if (provider) {
		gtk_style_context_remove_provider_for_screen(screen, GTK_STYLE_PROVIDER(provider));
		g_object_unref(provider);
	}
	provider = candidate;
}

static void on_palette_changed(G_GNUC_UNUSED GFileMonitor *monitor,
			       GFile *file,
			       GFile *other,
			       GFileMonitorEvent event,
			       G_GNUC_UNUSED gpointer data)
{
    char *basename = g_file_get_basename(other ? other : file);
    if (g_strcmp0(basename, "cursor.theme") == 0) load_cursor();
    if (g_strcmp0(basename, "power.status") == 0) load_power();
    g_free(basename);
	/* An atomic replacement reports the palette as the rename destination. */
	switch (event) {
	case G_FILE_MONITOR_EVENT_RENAMED:
		if (other && g_file_equal(other, palette_file))
			load_palette();
		break;
	case G_FILE_MONITOR_EVENT_CREATED:
	case G_FILE_MONITOR_EVENT_MOVED_IN:
	case G_FILE_MONITOR_EVENT_CHANGES_DONE_HINT:
		if (g_file_equal(file, palette_file))
			load_palette();
		break;
	default:
		break;
	}
}

static void install(void)
{
	const char *theme = g_getenv(ENV_THEME);
	const char *css = g_getenv(ENV_CSS);
	GError *error = NULL;

	/* Only applications launched by the session carry the marker variables. */
	if (!css || !*css || (!g_str_has_suffix(css, "/uwu.css") && g_strcmp0(theme, THEME_NAME) != 0)) {
		return;
	}
	screen = gdk_screen_get_default();
	if (!screen) {
		fprintf(stderr, "UwU GTK module: no screen for the palette provider\n");
		return;
	}
	palette_path = g_canonicalize_filename(css, NULL);
	palette_file = g_file_new_for_path(palette_path);
	GFile *directory = g_file_get_parent(palette_file);
	if (directory) {
		palette_monitor = g_file_monitor_directory(directory, G_FILE_MONITOR_WATCH_MOVES, NULL, &error);
		if (palette_monitor) {
			g_signal_connect(palette_monitor, "changed", G_CALLBACK(on_palette_changed), NULL);
		} else {
			fprintf(stderr, "UwU GTK palette monitor: %s\n", error->message);
			g_error_free(error);
		}
		g_object_unref(directory);
	}
	load_palette();
    load_cursor();
    load_power();
}

/* Called once by GTK when the module is listed in GTK_MODULES. */
void gtk_module_init(G_GNUC_UNUSED gint *argc, G_GNUC_UNUSED gchar ***argv)
{
	install();
}
