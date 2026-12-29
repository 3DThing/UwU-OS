#include <gtk/gtk.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "../auth-dialog/dialog.h"

static gchar *sudo_command(void)
{
    g_autofree gchar *path = g_strdup_printf("/proc/%ld/cmdline", (long)getppid());
    FILE *file = fopen(path, "re");
    if (!file)
        return NULL;

    char args[2048];
    size_t size = fread(args, 1, sizeof(args), file);
    fclose(file);
    const char *end = memchr(args, '\0', size);
    if (!end)
        return NULL;
    g_autofree gchar *name = g_path_get_basename(args);
    if (strcmp(name, "sudo") != 0)
        return NULL;

    GString *command = g_string_new("sudo");
    for (const char *arg = end + 1; arg < args + size; arg = end + 1) {
        end = memchr(arg, '\0', (size_t)(args + size - arg));
        if (!end) {
            g_string_append(command, " …");
            break;
        }
        g_autofree gchar *text = display_text(arg, end - arg);
        if (strpbrk(text, " \t'\"\\") || *text == '\0') {
            g_autofree gchar *quoted = g_shell_quote(text);
            g_string_append_printf(command, " %s", quoted);
        } else {
            g_string_append_printf(command, " %s", text);
        }
    }
    return g_string_free(command, FALSE);
}

static gboolean sudo_password_pipe(void)
{
    struct stat output;
    if (fstat(STDOUT_FILENO, &output) != 0 || !S_ISFIFO(output.st_mode))
        return FALSE;

    /* A setuid sudo parent keeps a root UID while the helper runs as the user.
     * Checking the real process prevents displaying a password prompt under a
     * same-user caller that merely sets argv[0] to "sudo". */
    g_autofree gchar *path = g_strdup_printf("/proc/%ld/status", (long)getppid());
    g_autofree gchar *status = NULL;
    if (!g_file_get_contents(path, &status, NULL, NULL))
        return FALSE;
    const gchar *ids = strstr(status, "\nUid:");
    unsigned real, effective, saved;
    return ids && sscanf(ids + 5, "%u %u %u", &real, &effective, &saved) == 3
               && (real == 0 || effective == 0 || saved == 0);
}

int main(int argc, char **argv)
{
    g_set_prgname("uwu-sudo-askpass");
    g_autofree gchar *command = sudo_command();
    if (!command || !sudo_password_pipe()) {
        fputs("UwU sudo: the password helper must be started by sudo\n", stderr);
        return 1;
    }
    if (!gtk_init_check(NULL, NULL)) {
        fputs("UwU sudo: cannot open the graphical session\n", stderr);
        return 1;
    }

    g_autofree gchar *prompt = display_text(argc > 1 ? argv[1] : "Пароль", -1);
    g_strstrip(prompt);
    AuthDialog ui = auth_dialog_new("Запрос sudo", command, *prompt ? prompt : "Пароль");
    GtkWidget *window = ui.window;
    GtkEntry *password = GTK_ENTRY(ui.entry);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(ui.entry);
    int status = 1;
    if (gtk_dialog_run(GTK_DIALOG(window)) == GTK_RESPONSE_OK) {
        const gchar *secret = gtk_entry_get_text(password);
        if (strpbrk(secret, "\r\n") == NULL && fprintf(stdout, "%s\n", secret) >= 0
            && fflush(stdout) == 0)
            status = 0;
    }
    gtk_entry_set_text(password, "");
    gtk_widget_destroy(window);
    return status;
}
