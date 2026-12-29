/* One-shot password authentication for the future native session lock.
 * Not a setuid helper. The caller must pass a private anonymous pipe,
 * close its write end, and accept only a normal exit status of zero.
 * No password in argv, environment, logs or stdout. */
#define _GNU_SOURCE
#include <errno.h>
#include <pwd.h>
#include <security/pam_appl.h>
#include <signal.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <unistd.h>

#define PASSWORD_MAX 512
#define CONVERSATION_MAX 32
#define AUTH_TIMEOUT_SEC 30

enum auth_exit { AUTH_OK = 0, AUTH_DENIED = 1, AUTH_ERROR = 2 };

struct credential {
    char password[PASSWORD_MAX + 1];
    bool used;
};

/* The write end must close: a short read is not a message boundary.
 * Read one extra byte to reject overlong inputs rather than truncate them.
 * Passwords are raw bytes, never newline-delimited. */
static bool read_password(int fd, struct credential *secret) {
    size_t size = 0;
    explicit_bzero(secret, sizeof(*secret));
    while (size < sizeof(secret->password)) {
        ssize_t got = read(fd, secret->password + size,
                           sizeof(secret->password) - size);
        if (got < 0 && errno == EINTR)
            continue;
        if (got < 0)
            goto rejected;
        if (got == 0) {
            if (size == 0 || memchr(secret->password, '\0', size))
                goto rejected;
            secret->password[size] = '\0';
            return true;
        }
        size += (size_t)got;
    }
rejected:
    explicit_bzero(secret, sizeof(*secret));
    return false;
}

static void clear_responses(struct pam_response *responses, int count) {
    for (int i = 0; i < count; ++i) {
        if (responses[i].resp) {
            explicit_bzero(responses[i].resp, strlen(responses[i].resp));
            free(responses[i].resp);
        }
    }
    free(responses);
}

/* This first component supports one non-echoed password challenge only.
 * Never send the same password to an additional OTP/other PAM challenge.
 * Multi-step conversations require a separate interactive protocol. */
static int password_conv(int count, const struct pam_message **messages,
                         struct pam_response **out, void *data) {
    struct credential *secret = data;
    if (!out)
        return PAM_CONV_ERR;
    *out = NULL;
    if (!secret || !messages || count < 1 || count > CONVERSATION_MAX)
        return PAM_CONV_ERR;
    struct pam_response *responses = calloc((size_t)count, sizeof(*responses));
    if (!responses)
        return PAM_BUF_ERR;
    int result = PAM_CONV_ERR;
    for (int i = 0; i < count; ++i) {
        if (!messages[i])
            goto failed;
        switch (messages[i]->msg_style) {
        case PAM_PROMPT_ECHO_OFF:
            if (secret->used)
                goto failed;
            secret->used = true;
            responses[i].resp = strdup(secret->password);
            /* PAM owns the response on success. Clear our original copy
             * immediately, including when allocation failed. */
            explicit_bzero(secret->password, sizeof(secret->password));
            if (!responses[i].resp) {
                result = PAM_BUF_ERR;
                goto failed;
            }
            break;
        case PAM_ERROR_MSG:
        case PAM_TEXT_INFO:
            /* No PAM strings are logged or interpreted as commands. */
            break;
        default:
            goto failed;
        }
    }
    *out = responses;
    return PAM_SUCCESS;
failed:
    clear_responses(responses, count);
    return result;
}

static bool same_user(pam_handle_t *pam, const char *name) {
    const void *value = NULL;
    return pam_get_item(pam, PAM_USER, &value) == PAM_SUCCESS &&
           value && strcmp(value, name) == 0;
}

int main(int argc, char **argv) {
    (void)argv;
    /* Never authenticate a username supplied by the UI or environment.
     * This executable must never run privileged. */
    uid_t uid = getuid();
    if (argc != 1 || uid == 0 || uid != geteuid() || getgid() != getegid())
        return AUTH_ERROR;

    struct stat input;
    if (fstat(STDIN_FILENO, &input) != 0 || !S_ISFIFO(input.st_mode))
        return AUTH_ERROR;
    if (prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0)
        return AUTH_ERROR;
    struct credential secret = {0};
    if (mlock(&secret, sizeof(secret)) != 0)
        return AUTH_ERROR;
    /* The eventual parent also enforces a deadline and kills/reaps a
     * stuck helper. This alarm bounds normal standalone invocation. */
    struct sigaction action = { .sa_handler = SIG_DFL };
    sigemptyset(&action.sa_mask);
    sigset_t unblock;
    sigemptyset(&unblock);
    sigaddset(&unblock, SIGALRM);
    int result = AUTH_ERROR;
    if (sigaction(SIGALRM, &action, NULL) != 0 ||
        sigprocmask(SIG_UNBLOCK, &unblock, NULL) != 0)
        goto done;
    alarm(AUTH_TIMEOUT_SEC);
    if (!read_password(STDIN_FILENO, &secret))
        goto done;
    close(STDIN_FILENO);

    struct passwd entry, *found = NULL;
    char user_buffer[16384];
    if (getpwuid_r(uid, &entry, user_buffer, sizeof(user_buffer), &found) != 0 ||
        !found || !entry.pw_name || !entry.pw_name[0] || entry.pw_uid != uid)
        goto done;

    struct pam_conv conversation = { password_conv, &secret };
    pam_handle_t *pam = NULL;
    int status = pam_start("uwu-session-lock", entry.pw_name, &conversation, &pam);
    if (status != PAM_SUCCESS)
        goto done;
    status = pam_authenticate(pam, PAM_DISALLOW_NULL_AUTHTOK);
    if (status == PAM_SUCCESS && (!secret.used || !same_user(pam, entry.pw_name)))
        status = PAM_AUTH_ERR;
    if (status == PAM_SUCCESS)
        status = pam_acct_mgmt(pam, PAM_DISALLOW_NULL_AUTHTOK);
    if (status == PAM_SUCCESS && !same_user(pam, entry.pw_name))
        status = PAM_AUTH_ERR;
    int end = pam_end(pam, status);
    if (end == PAM_SUCCESS)
        result = status == PAM_SUCCESS ? AUTH_OK : AUTH_DENIED;
done:
    alarm(0);
    explicit_bzero(&secret, sizeof(secret));
    munlock(&secret, sizeof(secret));
    return result;
}
