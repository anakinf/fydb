# FYDB Python SDK

FYDB Python SDK 第一版基于 `PyMySQL`，复用 MySQL 协议驱动，补齐 FYDB 常用管理操作与默认连接参数。

安装依赖：

```bash
python3 -m pip install -e sdk/python
```

最小示例：

```python
from fydb import ConnectionOptions, FydbClient

options = ConnectionOptions(user="root", password="root", database="system")
with FydbClient.connect(options) as client:
    rows = client.query("SHOW DATABASES")
    print(rows)
    print(client.show_engines())
    client.checkpoint()
```
