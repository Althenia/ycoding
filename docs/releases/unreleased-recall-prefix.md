# Recall and background work

- Recalled references keep their place in later model requests while their sources, access and input budget still permit replay. Tool results no longer move unchanged references to the end of the conversation.
- Built-in agents are instructed to use completion notifications instead of starting a separate wait command, and to await asynchronous tool results before inspecting them.
