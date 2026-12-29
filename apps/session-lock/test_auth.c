/* Exercise framing and conversation without trying real account passwords.
 * No authentication against the host PAM stack during CI. */
#define main uwu_auth_main
#include "main.c"
#undef main
#include <assert.h>

static bool parse(const char *bytes, size_t count, struct credential *secret) {
    int fds[2];
    assert(pipe(fds) == 0);
    assert(write(fds[1], bytes, count) == (ssize_t)count);
    assert(close(fds[1]) == 0);
    bool accepted = read_password(fds[0], secret);
    assert(close(fds[0]) == 0);
    return accepted;
}

int main(void) {
    struct credential secret;
    assert(!parse("", 0, &secret));
    assert(!parse("a\0b", 3, &secret));
    assert(secret.password[0] == 0);
    char long_password[PASSWORD_MAX + 1];
    memset(long_password, 'a', sizeof(long_password));
    assert(!parse(long_password, sizeof(long_password), &secret));
    assert(parse(long_password, PASSWORD_MAX, &secret));
    assert(strlen(secret.password) == PASSWORD_MAX);
    assert(parse("test\npassword", 13, &secret));
    assert(strcmp(secret.password, "test\npassword") == 0);

    const struct pam_message hidden = { PAM_PROMPT_ECHO_OFF, "password" };
    const struct pam_message info = { PAM_TEXT_INFO, "information" };
    const struct pam_message visible = { PAM_PROMPT_ECHO_ON, "username" };
    const struct pam_message *messages[] = { &info, &hidden };
    struct pam_response *responses = NULL;
    assert(password_conv(2, messages, &responses, &secret) == PAM_SUCCESS);
    assert(responses[0].resp == NULL);
    assert(strcmp(responses[1].resp, "test\npassword") == 0);
    assert(secret.used && secret.password[0] == 0);
    clear_responses(responses, 2);
    assert(password_conv(2, messages, &responses, &secret) == PAM_CONV_ERR);
    assert(responses == NULL);

    assert(parse("test", 4, &secret));
    const struct pam_message *twice[] = { &hidden, &hidden };
    assert(password_conv(2, twice, &responses, &secret) == PAM_CONV_ERR);
    assert(responses == NULL && secret.password[0] == 0);

    assert(parse("test", 4, &secret));
    const struct pam_message *echo_on[] = { &visible };
    assert(password_conv(1, echo_on, &responses, &secret) == PAM_CONV_ERR);
    assert(responses == NULL);
    explicit_bzero(&secret, sizeof(secret));
    return 0;
}
