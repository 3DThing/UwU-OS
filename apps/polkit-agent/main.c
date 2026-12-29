#define POLKIT_AGENT_I_KNOW_API_IS_SUBJECT_TO_CHANGE
#include <polkitagent/polkitagent.h>
#include <unistd.h>
#include "../auth-dialog/dialog.h"

typedef struct {
    PolkitAgentListener parent;
    GTask *task;
    GSource *cancel;
    PolkitAgentSession *session;
    GPtrArray *users;
    char *cookie;
    AuthDialog ui;
    GtkWidget *accounts, *status;
    gboolean waiting;
} Agent;

typedef PolkitAgentListenerClass AgentClass;
G_DEFINE_TYPE(Agent, agent, POLKIT_AGENT_TYPE_LISTENER)

static void stop_session(Agent *a)
{
    a->waiting = FALSE;
    gtk_entry_set_text(GTK_ENTRY(a->ui.entry), "");
    gtk_widget_set_sensitive(a->ui.entry, FALSE);
    gtk_widget_set_sensitive(a->ui.accept, FALSE);
    if (a->session) {
        g_signal_handlers_disconnect_by_data(a->session, a);
        polkit_agent_session_cancel(a->session);
        g_clear_object(&a->session);
    }
}

static void finish(Agent *a, gboolean cancelled)
{
    GTask *task = g_steal_pointer(&a->task);
    if (!task)
        return;
    if (a->cancel) {
        g_source_destroy(a->cancel);
        g_clear_pointer(&a->cancel, g_source_unref);
    }
    stop_session(a);
    gtk_widget_destroy(a->ui.window);
    g_clear_pointer(&a->users, g_ptr_array_unref);
    g_clear_pointer(&a->cookie, g_free);
    if (cancelled)
        g_task_return_new_error(task, POLKIT_ERROR, POLKIT_ERROR_CANCELLED, "Cancelled");
    else
        g_task_return_boolean(task, TRUE);
    g_object_unref(task);
}

static gboolean cancelled(GCancellable *c, gpointer data)
{
    (void)c;
    finish(data, TRUE);
    return G_SOURCE_REMOVE;
}

static void show_message(PolkitAgentSession *session, const char *message, Agent *a)
{
    (void)session;
    g_autofree char *text = display_text(message, -1);
    gtk_label_set_text(GTK_LABEL(a->status), text);
}

static void request(PolkitAgentSession *session, const char *message, gboolean echo, Agent *a)
{
    (void)session;
    (void)echo; /* Keep every PAM answer private, including secondary factors. */
    g_autofree char *prompt = display_text(message, -1);
    gtk_label_set_text(GTK_LABEL(a->ui.prompt), prompt);
    a->waiting = TRUE;
    gtk_widget_set_sensitive(a->ui.entry, TRUE);
    gtk_widget_set_sensitive(a->ui.accept, TRUE);
    gtk_widget_grab_focus(a->ui.entry);
}

static void completed(PolkitAgentSession *session, gboolean authorized, Agent *a)
{
    g_signal_handlers_disconnect_by_data(session, a);
    g_clear_object(&a->session);
    if (authorized) {
        finish(a, FALSE);
        return;
    }
    stop_session(a);
    gtk_label_set_text(GTK_LABEL(a->ui.prompt), "Не удалось подтвердить права");
    gtk_button_set_label(GTK_BUTTON(a->ui.accept), "Повторить");
    gtk_widget_set_sensitive(a->ui.accept, TRUE);
}

static void begin(GtkComboBox *accounts, Agent *a)
{
    stop_session(a);
    int index = gtk_combo_box_get_active(accounts);
    if (index < 0)
        return;
    gtk_label_set_text(GTK_LABEL(a->status), "");
    gtk_label_set_text(GTK_LABEL(a->ui.prompt), "Проверка…");
    gtk_button_set_label(GTK_BUTTON(a->ui.accept), "Подтвердить");
    a->session = polkit_agent_session_new(g_ptr_array_index(a->users, index), a->cookie);
    g_signal_connect(a->session, "request", G_CALLBACK(request), a);
    g_signal_connect(a->session, "show-info", G_CALLBACK(show_message), a);
    g_signal_connect(a->session, "show-error", G_CALLBACK(show_message), a);
    g_signal_connect(a->session, "completed", G_CALLBACK(completed), a);
    polkit_agent_session_initiate(a->session);
}

static void respond(GtkDialog *dialog, gint response, Agent *a)
{
    (void)dialog;
    if (response != GTK_RESPONSE_OK) {
        finish(a, TRUE);
    } else if (!a->session) {
        begin(GTK_COMBO_BOX(a->accounts), a);
    } else if (a->waiting) {
        GtkEntry *entry = GTK_ENTRY(a->ui.entry);
        const char *answer = gtk_entry_get_text(entry);
        if (strpbrk(answer, "\r\n"))
            return;
        a->waiting = FALSE;
        gtk_widget_set_sensitive(a->ui.accept, FALSE);
        gtk_widget_set_sensitive(a->ui.entry, FALSE);
        g_object_ref(entry);
        polkit_agent_session_response(a->session, answer);
        gtk_entry_set_text(entry, "");
        g_object_unref(entry);
    }
}

static GtkWidget *description(Agent *a, const char *message, int position)
{
    g_autofree char *text = display_text(message, -1);
    GtkWidget *widget = gtk_label_new(text);
    gtk_label_set_xalign(GTK_LABEL(widget), 0);
    gtk_label_set_line_wrap(GTK_LABEL(widget), TRUE);
    gtk_label_set_line_wrap_mode(GTK_LABEL(widget), PANGO_WRAP_WORD_CHAR);
    gtk_label_set_max_width_chars(GTK_LABEL(widget), 44);
    gtk_box_pack_start(GTK_BOX(a->ui.content), widget, FALSE, FALSE, 0);
    gtk_box_reorder_child(GTK_BOX(a->ui.content), widget, position);
    return widget;
}

static void initiate(PolkitAgentListener *listener, const char *action, const char *message,
                     const char *icon, PolkitDetails *details, const char *cookie,
                     GList *identities, GCancellable *cancel_token,
                     GAsyncReadyCallback callback, gpointer data)
{
    (void)icon;
    Agent *a = (Agent *)listener;
    GTask *task = g_task_new(listener, cancel_token, callback, data);
    g_task_set_check_cancellable(task, FALSE);
    if (a->task || g_cancellable_is_cancelled(cancel_token)) {
        g_task_return_new_error(task, POLKIT_ERROR, POLKIT_ERROR_CANCELLED, "Unavailable");
        g_object_unref(task);
        return;
    }
    a->users = g_ptr_array_new_with_free_func(g_object_unref);
    for (GList *it = identities; it; it = it->next)
        if (POLKIT_IS_UNIX_USER(it->data))
            g_ptr_array_add(a->users, g_object_ref(it->data));
    if (!a->users->len) {
        g_clear_pointer(&a->users, g_ptr_array_unref);
        g_task_return_new_error(task, POLKIT_ERROR, POLKIT_ERROR_FAILED, "No user identity");
        g_object_unref(task);
        return;
    }
    a->task = task;
    a->cookie = g_strdup(cookie);
    if (cancel_token) {
        a->cancel = g_cancellable_source_new(cancel_token);
        g_source_set_callback(a->cancel, G_SOURCE_FUNC(cancelled), a, NULL);
        g_source_attach(a->cancel, NULL);
    }

    g_autofree char *id = display_text(action, -1);
    a->ui = auth_dialog_new("Системная авторизация", id, "");
    description(a, message, 1);
    const char *program = details ? polkit_details_lookup(details, "program") : NULL;
    if (program)
        description(a, program, 3);
    a->accounts = gtk_combo_box_text_new();
    int selected = 0;
    for (guint i = 0; i < a->users->len; i++) {
        PolkitUnixUser *user = g_ptr_array_index(a->users, i);
        const char *name = polkit_unix_user_get_name(user);
        gint uid = polkit_unix_user_get_uid(user);
        g_autofree char *caption = g_strdup_printf("%s (UID %d)", name ? name : "Пользователь", uid);
        gtk_combo_box_text_append_text(GTK_COMBO_BOX_TEXT(a->accounts), caption);
        if ((uid_t)uid == getuid())
            selected = i;
    }
    gtk_box_pack_start(GTK_BOX(a->ui.content), a->accounts, FALSE, FALSE, 0);
    gtk_box_reorder_child(GTK_BOX(a->ui.content), a->accounts, program ? 4 : 3);
    gtk_combo_box_set_active(GTK_COMBO_BOX(a->accounts), selected);
    gtk_widget_set_sensitive(a->accounts, a->users->len > 1);
    a->status = description(a, "", program ? 5 : 4);
    g_signal_connect(a->accounts, "changed", G_CALLBACK(begin), a);
    g_signal_connect(a->ui.window, "response", G_CALLBACK(respond), a);
    gtk_widget_show_all(a->ui.window);
    begin(GTK_COMBO_BOX(a->accounts), a);
}

static gboolean result(PolkitAgentListener *listener, GAsyncResult *res, GError **error)
{
    g_return_val_if_fail(g_task_is_valid(res, listener), FALSE);
    return g_task_propagate_boolean(G_TASK(res), error);
}

static void agent_class_init(AgentClass *klass)
{
    klass->initiate_authentication = initiate;
    klass->initiate_authentication_finish = result;
}

static void agent_init(Agent *a) { (void)a; }

int main(void)
{
    g_set_prgname("uwu-polkit-agent");
    if (!gtk_init_check(NULL, NULL))
        return 1;
    g_autoptr(GError) error = NULL;
    PolkitSubject *subject = polkit_unix_session_new_for_process_sync(getpid(), NULL, &error);
    PolkitAgentListener *listener = g_object_new(agent_get_type(), NULL);
    gpointer registration = subject ? polkit_agent_listener_register(
        listener, POLKIT_AGENT_REGISTER_FLAGS_NONE, subject, NULL, NULL, &error) : NULL;
    g_clear_object(&subject);
    if (registration) {
        gtk_main();
        polkit_agent_listener_unregister(registration);
    } else {
        g_printerr("UwU Polkit: %s\n", error->message);
    }
    g_object_unref(listener);
    return registration ? 0 : 1;
}
