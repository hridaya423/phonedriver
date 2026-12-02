import os

from phonedriver import Phone


def test_signs_in_with_a_password_nothing_repeats(phone: Phone) -> None:
    secret = os.environ.get("PD_TEST_SECRET", "correct-horse-battery")
    phone.launch("dev.phonedriver.testbed", restart=True)
    phone.tap("Text")
    phone.type("ada@example.com", into="Plain")
    typed = phone.type(secret, into="Password", secret=True)
    email = phone.check("Plain", equals="ada@example.com")
    assert email.value == "ada@example.com"
    assert secret not in typed.text
