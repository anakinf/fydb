from fydb import ConnectionOptions, FydbClient


def main() -> None:
    options = ConnectionOptions(user="root", password="root", database="system")
    with FydbClient.connect(options) as client:
        print(client.query("SHOW DATABASES"))
        print(client.show_status())


if __name__ == "__main__":
    main()
