#pragma once
#include <gtk/gtk.h>

/* Geometry and typography follow PinkPie. */
static const char styles[] =
    "window.uwu-sudo { background: transparent; box-shadow: none; }"
    ".uwu-sudo-panel { background: @theme_bg_color; color: @theme_fg_color;"
    " border: 1px solid alpha(@theme_fg_color, 0.20); border-radius: 20px;"
    " font-family: 'Noto Sans', sans-serif; }"
    ".uwu-sudo-title { font-size: 20px; font-weight: bold; }"
    ".uwu-sudo-command { font-family: monospace; font-size: 13px;"
    " background: alpha(@theme_fg_color, 0.07); border-radius: 10px; padding: 3px 8px; }"
    ".uwu-sudo-prompt { font-size: 12px; font-weight: bold; }"
    ".uwu-sudo-panel entry { background: @theme_base_color; color: @theme_fg_color;"
    " border: 1px solid alpha(@theme_fg_color, 0.35); border-radius: 10px;"
    " box-shadow: none; padding: 0 12px; }"
    ".uwu-sudo-panel entry:focus { border-color: @theme_selected_bg_color; }"
    ".uwu-sudo-panel button { background: alpha(@theme_fg_color, 0.08);"
    " color: @theme_fg_color; border: 1px solid alpha(@theme_fg_color, 0.18);"
    " border-radius: 20px; box-shadow: none; text-shadow: none;"
    " font-size: 14px; font-weight: bold; padding: 0 12px; }"
    ".uwu-sudo-panel button:hover { background: alpha(@theme_fg_color, 0.15); }"
    ".uwu-sudo-panel button.uwu-sudo-confirm { background: @theme_selected_bg_color;"
    " color: @theme_selected_fg_color; }"
    ".uwu-sudo-panel button.uwu-sudo-confirm:hover { background: shade(@theme_selected_bg_color, 0.9); }"
    ".uwu-sudo-panel button:focus { outline: 1px solid currentColor; outline-offset: -4px; }";

static void style(GtkWidget *widget, const char *name)
{
    gtk_style_context_add_class(gtk_widget_get_style_context(widget), name);
}

static gchar *display_text(const gchar *text, gssize len)
{
    g_autofree gchar *valid = g_utf8_make_valid(text, len);
    GString *result = g_string_new(NULL);
    for (const gchar *c = valid; *c; c = g_utf8_next_char(c)) {
        gunichar ch = g_utf8_get_char(c);
        if (g_unichar_isprint(ch) && g_unichar_type(ch) != G_UNICODE_FORMAT)
            g_string_append_unichar(result, ch);
        else
            g_string_append_c(result, ' ');
    }
    return g_string_free(result, FALSE);
}

static GtkWidget *label(const char *text, const char *klass)
{
    GtkWidget *widget = gtk_label_new(text);
    gtk_label_set_xalign(GTK_LABEL(widget), 0);
    gtk_label_set_ellipsize(GTK_LABEL(widget), PANGO_ELLIPSIZE_END);
    style(widget, klass);
    return widget;
}

static void toggle_password(GtkEntry *entry, GtkEntryIconPosition position,
                            GdkEvent *event, gpointer data)
{
    (void)event;
    GtkWidget *preview = GTK_WIDGET(data);
    gboolean show = !gtk_widget_get_visible(preview);
    // Keep GtkEntry masked even during reveal: a visible entry may export the
    // selected text through PRIMARY or a drag. A non-selectable label cannot.
    gtk_label_set_text(GTK_LABEL(preview), show ? gtk_entry_get_text(entry) : "");
    gtk_widget_set_visible(preview, show);
    gtk_entry_set_icon_tooltip_text(entry, position,
                                   show ? "Скрыть пароль" : "Показать пароль");
}

static void stop_copy(GtkEntry *entry, gpointer data)
{
    (void)data;
    g_signal_stop_emission_by_name(entry, "copy-clipboard");
}

static void stop_cut(GtkEntry *entry, gpointer data)
{
    (void)data;
    g_signal_stop_emission_by_name(entry, "cut-clipboard");
}

static gboolean hide_password(GtkWidget *widget, GdkEventFocus *event, gpointer data)
{
    (void)event;
    GtkEntry *entry = GTK_ENTRY(widget);
    GtkWidget *preview = GTK_WIDGET(data);
    gtk_label_set_text(GTK_LABEL(preview), "");
    gtk_widget_hide(preview);
    gtk_entry_set_icon_tooltip_text(entry, GTK_ENTRY_ICON_SECONDARY, "Показать пароль");
    return FALSE;
}

static void hide_on_change(GtkEditable *editable, gpointer data)
{
    hide_password(GTK_WIDGET(editable), NULL, data);
}

static void cancel(GtkButton *button, GtkDialog *dialog)
{
    (void)button;
    gtk_dialog_response(dialog, GTK_RESPONSE_CANCEL);
}

static void confirm(GtkWidget *widget, GtkDialog *dialog)
{
    (void)widget;
    gtk_dialog_response(dialog, GTK_RESPONSE_OK);
}

typedef struct {
    GtkWidget *window, *content, *prompt, *entry, *accept;
} AuthDialog;

static AuthDialog auth_dialog_new(const char *title, const char *command, const char *prompt)
{
    GtkWidget *window = gtk_dialog_new();
    GtkWindow *dialog = GTK_WINDOW(window);
    gtk_window_set_title(dialog, title);
    gtk_window_set_modal(dialog, TRUE);
    gtk_window_set_decorated(dialog, FALSE);
    gtk_window_set_resizable(dialog, FALSE);
    GdkScreen *screen = gtk_widget_get_screen(window);
    GdkVisual *visual = gdk_screen_get_rgba_visual(screen);
    if (visual)
        gtk_widget_set_visual(window, visual);
    gtk_widget_set_app_paintable(window, TRUE);
    style(window, "uwu-sudo");

    static GtkCssProvider *provider;
    if (!provider) {
        provider = gtk_css_provider_new();
        gtk_css_provider_load_from_data(provider, styles, -1, NULL);
        gtk_style_context_add_provider_for_screen(screen, GTK_STYLE_PROVIDER(provider),
                                              GTK_STYLE_PROVIDER_PRIORITY_USER + 2);
    }

    GtkWidget *panel = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    gtk_widget_set_size_request(panel, 388, 224);
    style(panel, "uwu-sudo-panel");
    gtk_container_add(GTK_CONTAINER(gtk_dialog_get_content_area(GTK_DIALOG(window))), panel);
    GtkWidget *content = gtk_box_new(GTK_ORIENTATION_VERTICAL, 7);
    gtk_container_set_border_width(GTK_CONTAINER(content), 23);
    gtk_container_add(GTK_CONTAINER(panel), content);

    GtkWidget *heading = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    gtk_box_pack_start(GTK_BOX(heading), label("Требуется пароль", "uwu-sudo-title"), TRUE, TRUE, 0);
    gtk_box_pack_end(GTK_BOX(heading),
                     gtk_image_new_from_icon_name("changes-prevent-symbolic", GTK_ICON_SIZE_BUTTON),
                     FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(content), heading, FALSE, FALSE, 0);

    gtk_box_pack_start(GTK_BOX(content), label(command, "uwu-sudo-command"), FALSE, FALSE, 0);

    GtkWidget *question = label(prompt, "uwu-sudo-prompt");
    gtk_box_pack_start(GTK_BOX(content), question, FALSE, FALSE, 0);

    GtkWidget *entry = gtk_entry_new();
    GtkEntry *password = GTK_ENTRY(entry);
    gtk_entry_set_visibility(password, FALSE);
    gtk_entry_set_input_purpose(password, GTK_INPUT_PURPOSE_PASSWORD);
    gtk_entry_set_input_hints(password, GTK_INPUT_HINT_NO_SPELLCHECK | GTK_INPUT_HINT_NO_EMOJI);
    gtk_entry_set_icon_from_icon_name(password, GTK_ENTRY_ICON_SECONDARY, "view-reveal-symbolic");
    gtk_entry_set_icon_tooltip_text(password, GTK_ENTRY_ICON_SECONDARY, "Показать пароль");
    gtk_widget_set_size_request(entry, -1, 42);
    gtk_box_pack_start(GTK_BOX(content), entry, FALSE, FALSE, 0);
    GtkWidget *preview = gtk_label_new("");
    gtk_label_set_selectable(GTK_LABEL(preview), FALSE);
    gtk_label_set_ellipsize(GTK_LABEL(preview), PANGO_ELLIPSIZE_END);
    gtk_widget_set_no_show_all(preview, TRUE);
    gtk_box_pack_start(GTK_BOX(content), preview, FALSE, FALSE, 0);
    g_signal_connect(entry, "icon-release", G_CALLBACK(toggle_password), preview);
    g_signal_connect(entry, "copy-clipboard", G_CALLBACK(stop_copy), NULL);
    g_signal_connect(entry, "cut-clipboard", G_CALLBACK(stop_cut), NULL);
    g_signal_connect(entry, "focus-out-event", G_CALLBACK(hide_password), preview);
    g_signal_connect(entry, "changed", G_CALLBACK(hide_on_change), preview);
    gtk_drag_source_unset(entry);

    GtkWidget *buttons = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 4);
    GtkWidget *accept = gtk_button_new_with_label("Подтвердить");
    GtkWidget *abort = gtk_button_new_with_label("Отмена");
    style(accept, "uwu-sudo-confirm");
    gtk_widget_set_size_request(accept, 146, 40);
    gtk_widget_set_size_request(abort, 102, 40);
    gtk_box_pack_end(GTK_BOX(buttons), accept, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(buttons), abort, FALSE, FALSE, 0);
    gtk_box_pack_end(GTK_BOX(content), buttons, FALSE, FALSE, 0);
    g_signal_connect(accept, "clicked", G_CALLBACK(confirm), window);
    g_signal_connect(abort, "clicked", G_CALLBACK(cancel), window);
    g_signal_connect(entry, "activate", G_CALLBACK(confirm), window);

    return (AuthDialog){window, content, question, entry, accept};
}
