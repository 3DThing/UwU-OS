/* Exercise the GTK listener without registering on the system bus or running PAM. */
#define main agent_main
#include "main.c"
#undef main

static guint replies, cancellations, successes, failures;

void __wrap_polkit_agent_session_initiate(PolkitAgentSession *s)
{
    g_signal_emit_by_name(s, "request", "Пароль", FALSE);
}

void __wrap_polkit_agent_session_cancel(PolkitAgentSession *s)
{
    cancellations++;
    g_signal_emit_by_name(s, "completed", FALSE);
}

void __wrap_polkit_agent_session_response(PolkitAgentSession *s, const char *answer)
{
    g_assert_cmpstr(answer, ==, "test");
    replies++;
    g_signal_emit_by_name(s, "completed", replies > 1);
}

static void done(GObject *source, GAsyncResult *res, gpointer data)
{
    (void)data;
    g_autoptr(GError) error = NULL;
    if (polkit_agent_listener_initiate_authentication_finish(
            POLKIT_AGENT_LISTENER(source), res, &error))
        successes++;
    else {
        g_assert_error(error, POLKIT_ERROR, POLKIT_ERROR_CANCELLED);
        failures++;
    }
}

int main(void)
{
    gtk_init(NULL, NULL);
    Agent *a = g_object_new(agent_get_type(), NULL);
    PolkitAgentListener *listener = POLKIT_AGENT_LISTENER(a);
    GList *users = g_list_append(NULL, polkit_unix_user_new(0));
    users = g_list_append(users, polkit_unix_user_new(getuid()));
    g_autoptr(GCancellable) token = g_cancellable_new();
    for (int i = 0; i < 4; i++) {
        initiate(listener, "test.action", "Test", NULL, NULL, "test", users, token, done, NULL);
        if (i == 0) {
            g_assert_true(a->waiting);
            g_assert_false(gtk_entry_get_visibility(GTK_ENTRY(a->ui.entry)));
            gtk_entry_set_text(GTK_ENTRY(a->ui.entry), "discard");
            gtk_combo_box_set_active(GTK_COMBO_BOX(a->accounts), 0);
            g_assert_cmpstr(gtk_entry_get_text(GTK_ENTRY(a->ui.entry)), ==, "");
            gtk_entry_set_text(GTK_ENTRY(a->ui.entry), "test");
            gtk_button_clicked(GTK_BUTTON(a->ui.accept));
            g_assert_null(a->session);
            gtk_button_clicked(GTK_BUTTON(a->ui.accept));
            g_assert_true(a->waiting);
            gtk_entry_set_text(GTK_ENTRY(a->ui.entry), "test");
            gtk_button_clicked(GTK_BUTTON(a->ui.accept));
        } else if (i == 1) {
            gtk_dialog_response(GTK_DIALOG(a->ui.window), GTK_RESPONSE_DELETE_EVENT);
        } else if (i == 2) {
            g_cancellable_cancel(token);
        }
        while (successes + failures <= (guint)i)
            g_main_context_iteration(NULL, TRUE);
        g_assert_null(a->task);
    }
    g_assert_cmpuint(successes, ==, 1);
    g_assert_cmpuint(failures, ==, 3);
    g_assert_cmpuint(cancellations, ==, 3);
    g_list_free_full(users, g_object_unref);
    g_object_unref(a);
    return 0;
}
